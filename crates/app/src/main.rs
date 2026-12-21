//! TrainerManager 主程序（便携版）。
//! 线程模型（契约 §4）：UI 线程跑 Win32 消息泵 + D2D 渲染，只读不可变快照；
//! 网络检查在独立工作线程（tokio runtime 随线程创建），结果经 crossbeam 通道
//! 由 WM_TIMER 轮询取回；core 层无 Win32，platform 层无网络依赖。
mod automation;
mod covers;
mod host;
mod http;
mod library;
mod migration;
mod plugins;
mod settings;
mod steam;
mod updates;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::Local;
use clap::Parser;

use tm_core::config::{migrate, Store, Theme};
use tm_core::portable::resolve_dir;
use tm_core::detect::{detect, parse_game_paths};
use tm_core::game_names::{builtin_cn_map, lookup_cn};
use tm_core::marks::{is_fresh, parse_marks};
use tm_core::model::{BadgeKind, FlingInfo, Platform, ScanSnapshot};
use tm_core::naming::{format_size, sanitize_file_name};
use tm_core::portable::Portable;
use tm_core::view::{
    game_order_cmp, is_latest_of_game, sort_mode_from_idx, GameOrderInfo, SortMode,
};

use tm_platform::cover::decode;
use tm_platform::theme::Palette;
use tm_platform::win::detect::{epic_installed_names, steam_installed_appids, system_dark_mode};
use tm_platform::win::layout::{
    clamp_scroll, file_index_at, game_index_at, game_list_top, input_layout, menu_layout,
    modal_layout, progress_layout, sb_drag, sb_geom, sb_jump, tile_index_at, tiles_geom,
    RightBarLayout, RightTarget, FILE_HEADER_H, FILE_ROW_H, GAME_ITEM_H, GAP, LEFT_W, MARGIN,
    RIGHTBAR_H, RIGHT_X, SB_W, STATUS_H,
};
use tm_platform::win::render::{
    CtxMenuFrame, FileRow, FrameSnapshot, GameItem, InputFrame, LeftFrame, ListFrame, ModalFrame,
    ProgressFrame, RightBarFrame, ScrollFrame, TileItem, ToolbarFrame, ViewMode,
};
use tm_platform::win::toolbar::{date_idx, ToolbarAction, ToolbarLayout, ToolbarState, TOOLBAR_H};
use tm_platform::win::window::{run_live, InputEvent};

#[derive(Parser)]
#[command(name = "TrainerManager", version, about = "修改器管理器（便携版）")]
struct Args {
    /// 修改器目录（覆盖配置中的选择）
    trainer_dir: Option<PathBuf>,
    /// 主题（默认跟随系统）
    #[arg(long, value_enum, default_value = "system")]
    theme: ThemeArg,
    /// 离线模式：跳过 FLiNG 更新检查
    #[arg(long)]
    offline: bool,
    /// 打开设置页（WebView2 独立窗口，不进主界面）
    #[arg(long)]
    settings: bool,
    /// 强制重新抓取全部 Steam 封面（C# FetchCovers force 的 CLI 等价）
    #[arg(long)]
    recache: bool,
    /// 只补抓缺失封面并静默更新手工封面（C# FetchMissingCoversQuiet 的 CLI 等价）
    #[arg(long)]
    fetch_missing: bool,
    /// 自动化子命令（无子命令 = 打开主界面）
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

/// CLI 子命令（契约 §5）：全部经命名管道交给运行中的实例；
/// 无实例时自动拉起隐藏实例（serve）再重试。
#[derive(clap::Subcommand)]
enum Cmd {
    /// 检查实例是否运行（版本/目录信息）
    Ping,
    /// 扫描修改器目录并列出游戏
    Scan,
    /// 联网检查 FLiNG 修改器更新
    CheckUpdates {
        /// 只检查本机已安装的游戏（Steam/Epic/自定义目录）
        #[arg(long)]
        installed_only: bool,
    },
    /// 下载最新修改器（落盘到对应游戏文件夹）
    Download {
        /// 只下载指定游戏
        #[arg(long)]
        game: Option<String>,
        /// 下载全部"有更新未查看"的游戏
        #[arg(long)]
        all_outdated: bool,
    },
    /// 列出有更新的游戏（读本地缓存，不联网）
    ListOutdated,
    /// 设置修改器目录 / 游戏安装目录（写入配置）
    SetDir {
        /// 修改器存放目录
        #[arg(long)]
        trainer_dir: Option<PathBuf>,
        /// 游戏安装目录（可多个，覆盖原有列表）
        #[arg(long, num_args = 1..)]
        install_dirs: Vec<PathBuf>,
    },
    /// 后台服务模式：隐藏窗口 + 管道服务端（供 CLI 自动拉起）
    #[command(hide = true)]
    Serve,
}

#[derive(clap::ValueEnum, Clone, Copy)]
enum ThemeArg {
    System,
    Dark,
    Light,
}

impl From<ThemeArg> for Theme {
    fn from(t: ThemeArg) -> Self {
        match t {
            ThemeArg::System => Theme::System,
            ThemeArg::Dark => Theme::Dark,
            ThemeArg::Light => Theme::Light,
        }
    }
}

/// 一行游戏（扫描 + 检测 + 中文名后的完整展示数据）。
struct Row {
    game: String,
    cn: Option<String>,
    platform: Option<Platform>,
    size: u64,
    local_max: chrono::NaiveDateTime,
    cover: Option<image::RgbaImage>,
    /// (文件名, 大小)：插件 GamesList/GameGet 用。
    files: Vec<(String, u64)>,
    /// 与 files 平行的每文件完整路径（运行/资源管理器定位用）。
    paths: Vec<PathBuf>,
    /// 与 files 平行的每文件修改时间（工具栏时间筛选用）。
    file_times: Vec<chrono::NaiveDateTime>,
    /// 修改器文件所在目录（C# Path.GetDirectoryName(en.Path)；下载落盘用）。
    folder: PathBuf,
}

/// UI 线程与工作线程共享的状态（poll 回调里加锁取结果）。
struct UiState {
    rows: Vec<Row>,
    fling: BTreeMap<String, FlingInfo>,
    marks: BTreeMap<String, (BadgeKind, chrono::NaiveDate)>,
    /// 游戏名→Steam appid 缓存（"-" 为当天负缓存）。
    steam_cache: BTreeMap<String, String>,
    /// 平台检测快照（工作线程刷新 appid 后重算平台用）。
    snap: ScanSnapshot,
    palette: Palette,
    /// 工具栏交互状态（搜索词/时间筛选/焦点/下拉）。
    toolbar: ToolbarState,
    dirty: bool,
    /// 当前选中游戏（None = "全部游戏" → 图块视图；C# lstGames 选中项）。
    sel_game: Option<String>,
    /// 排序下拉下标（默认 1 = 按时间降序，C# cmbSort.SelectedIndex = 1）。
    sort_idx: usize,
    /// 文件列表选中行下标。
    sel_file: Option<usize>,
    /// 左侧游戏列表滚动量（逻辑像素）。
    scroll_left: f32,
    /// 右侧内容区滚动量（逻辑像素）。
    scroll_right: f32,
    /// 正在拖拽的滚动条 thumb：(0 = 左列表, 1 = 右列表, thumb 顶相对按下点的偏移)。
    drag_sb: Option<(u8, f32)>,
    /// 排序下拉弹层展开中。
    sort_open: bool,
    /// 图块视图当前显示的游戏序列（build_frame 写，点击坐标映射用）。
    vis_games: Vec<String>,
    /// 筛选+排序后的平铺条目 (游戏, 路径, 修改时间)——C# `current`，RunEntry 回退用。
    cur_flat: Vec<(String, PathBuf, chrono::NaiveDateTime)>,
    /// 与文件列表行平行的完整路径（运行/打开文件夹用）。
    list_paths: Vec<PathBuf>,
    /// 状态栏显示用的根目录文本。
    root: String,
    /// 当前修改器目录（目录选择对话框初始位置、切目录后重扫描用）。
    root_path: Option<PathBuf>,
    /// 鼠标位置（逻辑像素；None = 窗口外）。悬停高亮用。
    mouse: Option<(f32, f32)>,
    /// 右键菜单弹出位置（客户端逻辑坐标；C# lstGames ContextMenuStrip，overlay 实现）。
    ctx_menu: Option<(f32, f32)>,
    /// DarkMsg 模态框（None = 不显示；显示期间其余输入被吞，C# ShowDialog 语义）。
    modal: Option<ModalData>,
    /// 输入对话框（C# FetchCoverManual 2055；窗口内 overlay）。
    input: Option<InputData>,
    /// 进度对话框（C# ProgressForm 4643；窗口内 overlay）。
    progress: Option<ProgressData>,
    /// 插入符闪烁开关（poll 定时翻转；仅 input 显示时驱动）。
    caret_on: bool,
    /// 下载进行中（C# WaitCursor 等价：期间忽略全部输入，偏差记入提交信息）。
    busy: bool,
}

/// DarkMsg 模态框数据（C# DarkMsgForm 4460；窗口内 overlay 实现）。
#[derive(Clone)]
struct ModalData {
    caption: String,
    text: String,
    /// 是/否 双按钮；false = 单"确定"。
    yes_no: bool,
    /// true = 警告（橙三角）；false = 信息（蓝圆）。
    warn: bool,
}

/// 输入对话框数据（C# FetchCoverManual；窗口内 overlay 实现，文本编辑态）。
struct InputData {
    /// 标题栏文字（C# dlg.Text）。
    caption: String,
    /// 粗体标题行（为“…”获取封面）。
    title: String,
    /// 提示行。
    hint: String,
    /// 文本框内容。
    text: String,
    /// 插入符（字符下标；编辑操作全部按 char 索引）。
    caret: usize,
    /// 初始全选（C# txt.SelectAll()）：下一个字符整体替换。
    sel_all: bool,
}

/// 进度对话框数据（C# ProgressForm；窗口内 overlay 实现）。
struct ProgressData {
    /// 标题栏文字（C# "正在从 Steam 获取封面..."）。
    title: String,
    /// 状态行（Report 文本；空 = 尚无进度）。
    text: String,
    done: usize,
    total: usize,
}

/// 右键菜单项（C# AttachGameMenu 1183 顺序；"添加新游戏/查看 FLiNG 信息"整窗
/// 延到 v0.6.0，届时按 C# 完整顺序补齐）。(文字, 是否分隔条)。
fn menu_items() -> Vec<(String, bool)> {
    [
        "获取 / 更新封面",
        "手动输入名称获取封面...",
        "下载最新版修改器",
        "打开 FLiNG 修改器页面",
        "打开修改器文件夹",
        "打开游戏目录",
    ]
    .iter()
    .map(|s| (s.to_string(), false))
    .collect()
}

/// C# 3269/1252 共用文案（FLiNG 缓存无链接）。
const NO_UPDATE_MSG: &str = "该游戏还没有检查过更新，请先点击“游戏修改器更新”。";

enum UiEvent {
    /// FLiNG 更新检查完成（结果已并入共享状态，这里只作重绘信号）。
    Fling,
    /// Steam appid 缓存刷新完成，行内平台可能已变化。
    Detected,
    /// 菜单"下载最新版修改器"完成（游戏名 + 结果；成功后 poll 里刷新缓存+重扫）。
    Download(String, Result<updates::DownloadedFile, String>),
    /// 菜单"获取 / 更新封面"完成（要写入 GameNames 的 (游戏, 中文名) 列表）。
    CoverBatch(Vec<(String, String)>),
    /// 菜单"手动输入名称获取封面"完成（游戏名 + 搜索词 + 是否成功）。
    ManualCover(String, String, bool),
}

fn main() {
    let mut args = Args::parse();
    // 子命令：Serve 之外的都走客户端路径（发完即退，不开窗口）
    let serve = match args.cmd.take() {
        Some(Cmd::Serve) => true,
        Some(cmd) => {
            if let Err(e) = cli_mode(&cmd) {
                eprintln!("错误: {e}");
                std::process::exit(1);
            }
            return;
        }
        None => false,
    };
    if let Err(e) = run(args, serve) {
        eprintln!("错误: {e}");
        std::process::exit(1);
    }
}

/// CLI 子命令客户端：连管道 → 发请求 → 打印中文摘要。
fn cli_mode(cmd: &Cmd) -> Result<(), String> {
    use serde_json::{json, Value};
    use std::time::Duration;

    let portable = Portable::from_exe_dir();
    let name = automation::pipe_name_for(&portable);
    let (c, a, timeout): (&str, Value, Duration) = match cmd {
        Cmd::Ping => ("ping", json!({}), Duration::from_secs(5)),
        Cmd::Scan => ("scan", json!({}), Duration::from_secs(30)),
        Cmd::CheckUpdates { installed_only } => (
            "check-updates",
            json!({"installed_only": installed_only}),
            Duration::from_secs(600),
        ),
        Cmd::Download { game, all_outdated } => (
            "download",
            json!({"game": game, "all_outdated": all_outdated}),
            Duration::from_secs(600),
        ),
        Cmd::ListOutdated => ("list-outdated", json!({}), Duration::from_secs(5)),
        Cmd::SetDir { trainer_dir, install_dirs } => (
            "set-dir",
            json!({
                "trainer_dir": trainer_dir.as_ref().map(|p| p.to_string_lossy().to_string()),
                "install_dirs": (!install_dirs.is_empty()).then(|| install_dirs.iter()
                    .map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>()),
            }),
            Duration::from_secs(5),
        ),
        Cmd::Serve => return Err("Serve 不应出现在客户端路径".to_string()),
    };
    let resp = cli_request(&name, c, &a, timeout)?;
    let text = automation::format_response(c, &resp)?;
    println!("{text}");
    Ok(())
}

/// 管道请求；错误码 2（无此管道）时自动拉起隐藏实例并重试（最多 ~15 秒）。
fn cli_request(name: &str, cmd: &str, args: &serde_json::Value, timeout: std::time::Duration) -> Result<serde_json::Value, String> {
    use tm_platform::win::pipe::pipe_request;

    let req = serde_json::to_vec(&serde_json::json!({"cmd": cmd, "args": args})).unwrap_or_default();
    let mut launched = false;
    for _ in 0..30 {
        match pipe_request(name, &req, timeout) {
            Ok(resp) => {
                return serde_json::from_slice(&resp).map_err(|_| "管道响应不是合法 JSON".to_string())
            }
            Err(e) => {
                if e.raw_os_error() == Some(2) && !launched {
                    // 没有实例在跑：自动拉起隐藏 GUI 服务实例
                    launch_hidden_server();
                    launched = true;
                } else {
                    return Err(format!("无法连接 {name}：{e}"));
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Err("实例启动超时，管道仍未就绪".to_string())
}

/// 以分离 + 无控制台方式启动 `TrainerManager serve`（隐藏窗口）。
fn launch_hidden_server() {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .arg("serve")
            // 必须断开 stdio 继承：否则 CLI 输出被重定向到管道时，
            // serve 持有句柄会让管道一直不 EOF，外层（如 Measure-Command/脚本）挂起。
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
            .spawn();
    }
}

fn run(args: Args, serve: bool) -> Result<(), String> {
    let portable = Portable::from_exe_dir();
    let writable = portable.probe_writable();
    let store = Store::new(portable.data_dir());
    let (mut cfg, _source) = store.load();
    cfg = migrate(cfg);

    // 旧配置一键迁移（C# TrainerManager.ini / GameNames.txt → data/config.json；
    // 幂等、只补缺失项，旧文件只读保留）。原来仅首跑导入 GameNames 的逻辑并入此处。
    migration::migrate_and_save(&portable, &mut cfg, &store, writable);

    // 修改器目录：命令行 > 配置（双形态解析）
    let trainer_dir: Option<PathBuf> = match args.trainer_dir {
        Some(d) => Some(d),
        None => cfg.trainer_dir.as_ref().and_then(|r| {
            resolve_dir(
                Path::new(&r.absolute),
                r.portable_rel.as_deref().map(Path::new),
                &portable.root,
            )
        }),
    };

    // 设置页模式（--settings）：不进主 UI，独立 WebView2 窗口
    if args.settings {
        return run_settings_mode(portable, &cfg, trainer_dir, writable, args.theme.into());
    }

    // 命名管道服务端（契约 §5）：CLI 子命令/自动化经此通信。
    // 同根目录已有实例时创建失败，只提示不致命。
    automation::spawn_server(automation::AutoCtx {
        portable: portable.clone(),
        store: Store::new(portable.data_dir()),
        writable,
    });

    let builtin = builtin_cn_map();
    // 显示名查询：先用户映射后内置映射（普通闭包，避免长期占用 cfg 可变借用）。
    let cn_lookup = |map: &BTreeMap<String, String>, en: &str| -> Option<String> {
        if let Some(v) = lookup_cn(map, en) {
            return Some(v.trim().to_string());
        }
        lookup_cn(&builtin, en).map(|s| s.to_string())
    };

    // 标记 / 缓存文件（C# rootPath 下）
    let marks_path = trainer_dir.as_ref().map(|d| d.join("_recent_marks.txt"));
    let mut marks: BTreeMap<String, (BadgeKind, chrono::NaiveDate)> = marks_path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| parse_marks(&t))
        .unwrap_or_default();
    let fling_path = trainer_dir.as_ref().map(|d| d.join("_fling_updates.txt"));
    let fling = fling_path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| updates::load_fling_cache_from_text(&t))
        .unwrap_or_default();
    let today = Local::now().date_naive();
    let steam_path = trainer_dir.as_ref().map(|d| d.join("_steam_apps.txt"));
    let steam_cache = steam_path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| updates::load_steam_appids_text(&t, &today.format("%Y-%m-%d").to_string()))
        .unwrap_or_default();

    // 扫描 + 新游戏标记（C# MarkRecent：首次见记 new，7 天有效）
    let scanned = trainer_dir
        .as_ref()
        .map(|d| library::scan(d))
        .unwrap_or_default();

    // CLI 封面维护（--recache / --fetchmissing）：进主界面前同步完成。
    // C# FetchCovers(force) / FetchMissingCoversQuiet 的控制台等价，进度走 stderr。
    if (args.recache || args.fetch_missing) && !args.offline {
        if let Some(dir) = trainer_dir.as_ref() {
            let games: Vec<String> = scanned
                .iter()
                .filter(|g| g.game != tm_core::model::UNSORTED)
                .map(|g| g.game.clone())
                .collect();
            let pairs: Vec<(String, Option<String>)> =
                games.iter()
                    .map(|g| (g.clone(), cn_lookup(&cfg.game_names, g)))
                    .collect();
            match http::HttpFetcher::new() {
                Ok(fetcher) => {
                    let cdir = covers::covers_dir(dir);
                    let mut ids = covers::load_cover_ids(&covers::cover_ids_path(&cdir));
                    let names = if args.recache {
                        eprintln!("[recache] 抓取全部封面，共 {} 个游戏", pairs.len());
                        let (done, ok, names) = covers::fetch_covers(
                            &fetcher,
                            &cdir,
                            &pairs,
                            true,
                            std::mem::take(&mut ids),
                            &|d, g, ok| eprintln!("[recache {d}/{}] {g}（已抓 {ok}）", pairs.len()),
                        );
                        eprintln!("[recache] 完成 {done} 个，成功 {ok} 个");
                        names
                    } else {
                        let plan = covers::plan_missing(&games, &cdir);
                        if plan.has_dups {
                            eprintln!("[fetchmissing] 检测到重复封面文件，已删除并加入重抓清单");
                        }
                        let todo: Vec<(String, Option<String>)> = plan
                            .todo
                            .iter()
                            .filter_map(|g| pairs.iter().find(|(n, _)| n == g).cloned())
                            .collect();
                        eprintln!("[fetchmissing] 待抓 {} 个", todo.len());
                        let (done, ok, names) = covers::fetch_covers(
                            &fetcher,
                            &cdir,
                            &todo,
                            false,
                            std::mem::take(&mut ids),
                            &|d, g, ok| eprintln!("[fetchmissing {d}/{}] {g}（已抓 {ok}）", todo.len()),
                        );
                        eprintln!("[fetchmissing] 完成 {done} 个，成功 {ok} 个");
                        names
                    };
                    save_game_names(&portable.root, &mut cfg.game_names, &builtin, &names);
                }
                Err(e) => eprintln!("封面抓取跳过：网络初始化失败 {e}"),
            }
        }
    }

    // 平台扫描快照
    let mut snap = ScanSnapshot::default();
    snap.steam_installed_ids = steam_installed_appids();
    snap.epic_names = epic_installed_names().into_iter().collect();
    let game_paths = portable.root.join("GamePaths.txt");
    if let Ok(text) = std::fs::read_to_string(&game_paths) {
        snap.custom_dirs = parse_game_paths(&text, |p| p.is_dir())
            .into_iter()
            .map(PathBuf::from)
            .collect();
    }

    // 封面目录 = 修改器目录下 _covers（C# rootPath/_covers；`_` 开头不会被扫描器收进）
    let covers_dir: Option<PathBuf> = trainer_dir.as_ref().map(|d| covers::covers_dir(d));
    let mut rows: Vec<Row> = Vec::new();
    let mut marks_changed = false;
    for g in scanned {
        let cn = cn_lookup(&cfg.game_names, &g.game);
        let platform = detect(&g.game, cn.as_deref(), steam_cache.get(&g.game).map(|s| s.as_str()), &snap);
        let cover = covers_dir
            .as_ref()
            .and_then(|d| load_cover(d, &g.game));
        let local_max = g.entries.iter().map(|e| e.modified).max().unwrap_or_else(epoch);
        let size = g.total_size();
        let files: Vec<(String, u64)> =
            g.entries.iter().map(|e| (e.name.clone(), e.size)).collect();
        let paths: Vec<PathBuf> = g.entries.iter().map(|e| e.path.clone()).collect();
        let file_times: Vec<chrono::NaiveDateTime> =
            g.entries.iter().map(|e| e.modified).collect();
        let folder = g
            .entries
            .first()
            .and_then(|e| e.path.parent())
            .map(|p| p.to_path_buf())
            .unwrap_or_default();
        if !marks.contains_key(&g.game) && g.game != tm_core::model::UNSORTED {
            marks.insert(g.game.clone(), (BadgeKind::New, today));
            marks_changed = true;
        }
        rows.push(Row {
            game: g.game,
            cn,
            platform,
            size,
            local_max,
            cover,
            files,
            paths,
            file_times,
            folder,
        });
    }
    if marks_changed && writable {
        if let Some(p) = &marks_path {
            let _ = std::fs::write(p, tm_core::marks::render_marks(&marks));
        }
    }

    let theme: Theme = args.theme.into();
    let palette = Palette::resolve(theme, system_dark_mode());
    let dark_title = palette.bg == Palette::dark().bg;

    let toolbar_state = ToolbarState::default();
    let root_disp = trainer_dir
        .as_ref()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "(修改器目录未设置)".to_string());
    let shared = Arc::new(Mutex::new(UiState {
        rows,
        fling,
        marks,
        steam_cache,
        snap,
        palette,
        toolbar: toolbar_state,
        dirty: false,
        sel_game: None,
        sort_idx: 1,
        sel_file: None,
        scroll_left: 0.0,
        scroll_right: 0.0,
        drag_sb: None,
        sort_open: false,
        vis_games: Vec::new(),
        cur_flat: Vec::new(),
        list_paths: Vec::new(),
        root: root_disp.clone(),
        root_path: trainer_dir.clone(),
        mouse: None,
        ctx_menu: None,
        modal: None,
        input: None,
        progress: None,
        caret_on: false,
        busy: false,
    }));
    let initial = {
        let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
        build_frame(&mut st)
    };
    let (tx, rx) = crossbeam_channel::unbounded::<UiEvent>();
    let f5_tx = tx.clone();
    let dl_tx = tx.clone();
    let menu_tx = tx.clone();

    // 工作线程：Steam appid 刷新 + FLiNG 更新检查（离线或无目录时跳过）。
    // 契约 §4：全部网络处理都在这个线程，UI 线程只经通道取结果。
    if !args.offline {
        if let Some(dir) = trainer_dir.clone() {
            let shared2 = Arc::clone(&shared);
            let today_s = today.format("%Y-%m-%d").to_string();
            std::thread::spawn(move || {
                let fetcher = match http::HttpFetcher::new() {
                    Ok(f) => f,
                    Err(_) => return,
                };

                // 1) Steam appid 刷新（与 F5 共用 steam_refresh_work）
                steam_refresh_work(&fetcher, &shared2, &dir, &today_s, writable);
                let _ = tx.send(UiEvent::Detected);

                // 2) FLiNG 更新检查（C# CheckUpdates 3089：跳过 "(未整理)"）
                let items: Vec<updates::CheckItem> = {
                    let st = shared2.lock().unwrap();
                    st.rows
                        .iter()
                        .filter(|r| r.game != tm_core::model::UNSORTED)
                        .map(|r| updates::CheckItem {
                            game: r.game.clone(),
                            local_max: r.local_max,
                        })
                        .collect()
                };
                if items.is_empty() {
                    return;
                }
                let map = updates::check_updates(&fetcher, &items);
                if map.is_empty() {
                    return;
                }
                // 合并进缓存（seen 以旧值为准），可写时落盘
                let merged = {
                    let mut st = shared2.lock().unwrap();
                    for (game, info) in map {
                        let mut info = info;
                        if let Some(old) = st.fling.get(&game) {
                            info.seen = info.seen || old.seen;
                        }
                        st.fling.insert(game, info);
                    }
                    updates::render_fling_cache(&st.fling)
                };
                let _ = std::fs::write(dir.join("_fling_updates.txt"), merged);
                let _ = tx.send(UiEvent::Fling);
            });
        }
    }

    // 插件宿主线程：plugins/*.js 独立求值，绝不占 UI 线程（契约 §6）。
    // 插件可见的 rows 为启动时快照；动态刷新随 4c 设置页一并接。
    let plugin_infos = plugins::discover(&portable.plugins_dir());
    if !plugin_infos.is_empty() {
        match http::HttpFetcher::new() {
            Ok(fetcher) => {
                let (rows_view, epic_names, custom_dirs, steam_count) = {
                    let st = shared.lock().unwrap();
                    let rows_view: Vec<host::RowView> = st
                        .rows
                        .iter()
                        .map(|r| host::RowView {
                            game: r.game.clone(),
                            cn: r.cn.clone(),
                            platform: r.platform.map(|p| format!("{p:?}")),
                            size: r.size,
                            local_max: r.local_max,
                            files: r.files.clone(),
                            folder: r.folder.clone(),
                        })
                        .collect();
                    (
                        rows_view,
                        st.snap.epic_names.clone(),
                        st.snap.custom_dirs.clone(),
                        st.snap.steam_installed_ids.len(),
                    )
                };
                let install_dirs = cfg
                    .install_dirs
                    .iter()
                    .filter_map(|r| {
                        resolve_dir(
                            Path::new(&r.absolute),
                            r.portable_rel.as_deref().map(Path::new),
                            &portable.root,
                        )
                    })
                    .collect();
                let plugins_list: Vec<(String, PathBuf)> = plugin_infos
                    .iter()
                    .map(|p| (p.name.clone(), p.path.clone()))
                    .collect();
                let shared_p = Arc::new(Mutex::new(host::HostCtx {
                    root: portable.root.clone(),
                    data_dir: portable.data_dir(),
                    plugins_dir: portable.plugins_dir(),
                    writable,
                    theme,
                    trainer_dir: trainer_dir.clone(),
                    install_dirs,
                    rows: rows_view,
                    steam_installed_count: steam_count,
                    epic_names,
                    custom_dirs,
                    plugins: plugins_list,
                    fetcher: Arc::new(fetcher),
                }));
                std::thread::spawn(move || {
                    let logs = plugins::run_all(shared_p, &plugin_infos);
                    for (name, log) in &logs {
                        if !log.is_empty() {
                            eprintln!("[plugin {name}] {log}");
                        }
                    }
                });
            }
            Err(e) => eprintln!("插件宿主启动失败: {e}"),
        }
    }

    // poll 回调：UI 线程每 200ms 取一次通道结果，有变化才重绘
    let poll_shared = Arc::clone(&shared);
    let poll_dir = trainer_dir.clone();
    let poll = move || -> Option<FrameSnapshot> {
        // 后台线程 panic 会毒化锁；UI 回调里不能让它级联 abort，取内层数据继续跑
        let mut st = poll_shared.lock().unwrap_or_else(|e| e.into_inner());
        let mut changed = false;
        let mut rescan_dir: Option<PathBuf> = None;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                UiEvent::Fling | UiEvent::Detected => changed = true,
                UiEvent::Download(game, res) => {
                    // C# 3344-3350：成功 → has_update=false + SaveFlingCache + MarkRecent
                    // + Scan/ApplyFilter + "已下载"弹窗；失败 → 警告弹窗。
                    st.busy = false;
                    match res {
                        Ok(d) => {
                            if let Some(fi) = st.fling.get_mut(&game) {
                                fi.has_update = false;
                            }
                            st.marks
                                .insert(game.clone(), (BadgeKind::Upd, Local::now().date_naive()));
                            if let Some(dir) = &poll_dir {
                                if writable {
                                    let _ = std::fs::write(
                                        dir.join("_fling_updates.txt"),
                                        updates::render_fling_cache(&st.fling),
                                    );
                                    let _ = std::fs::write(
                                        dir.join("_recent_marks.txt"),
                                        tm_core::marks::render_marks(&st.marks),
                                    );
                                }
                                rescan_dir = Some(dir.clone());
                            }
                            st.modal = Some(ModalData {
                                caption: "下载修改器".to_string(),
                                text: format!(
                                    "已下载：{}\n位置：{}",
                                    d.file_name,
                                    d.folder.to_string_lossy()
                                ),
                                yes_no: false,
                                warn: false,
                            });
                        }
                        Err(e) => {
                            st.modal = Some(ModalData {
                                caption: "下载修改器".to_string(),
                                text: e,
                                yes_no: false,
                                warn: true,
                            });
                        }
                    }
                    changed = true;
                }
                UiEvent::CoverBatch(names) => {
                    // C# miCover → FetchCovers([g], true) 收尾：SaveGameNames +
                    // coverCache.Clear + ApplyFilter（重扫等价）。无失败弹窗。
                    st.busy = false;
                    st.progress = None;
                    if !names.is_empty() && writable {
                        if let Some(dir) = &poll_dir {
                            save_cover_names(dir, &names);
                        }
                        for (g, cn) in &names {
                            if let Some(r) = st.rows.iter_mut().find(|r| &r.game == g) {
                                r.cn = Some(cn.clone());
                            }
                        }
                        if let Some(dir) = &poll_dir {
                            rescan_dir = Some(dir.clone());
                        }
                    }
                    changed = true;
                }
                UiEvent::ManualCover(game, kw, ok) => {
                    // C# FetchCoverManual 2151-2164：成功 → SaveGameName +
                    // SaveManualGame + 重扫；失败 → 警告弹窗。
                    st.busy = false;
                    st.progress = None;
                    if ok {
                        if writable {
                            if let Some(dir) = &poll_dir {
                                save_cover_names(dir, &[(game.clone(), kw.clone())]);
                                let cdir = covers::covers_dir(dir);
                                covers::save_manual_game(&covers::manual_games_path(&cdir), &game);
                            }
                        }
                        if let Some(r) = st.rows.iter_mut().find(|r| r.game == game) {
                            r.cn = Some(kw.clone());
                        }
                        if let Some(dir) = &poll_dir {
                            rescan_dir = Some(dir.clone());
                        }
                    } else {
                        st.modal = Some(ModalData {
                            caption: "获取封面".to_string(),
                            text: format!("没有找到“{kw}”的封面。\n可以换个名称（英文或中文）再试一次。"),
                            yes_no: false,
                            warn: true,
                        });
                    }
                    changed = true;
                }
            }
        }
        if let Some(dir) = rescan_dir {
            // 下载成功后 C# Scan()：重扫把新文件收进列表（F5 等价路径）
            drop(st);
            refresh_scan(&poll_shared, &dir, writable, &dl_tx);
            st = poll_shared.lock().unwrap_or_else(|e| e.into_inner());
        }
        // 搜索框聚焦时翻转光标相位并持续重绘（闪烁）
        if st.toolbar.focus_search {
            st.toolbar.toggle_caret();
            changed = true;
        }
        // 输入对话框打开时同样驱动插入符闪烁
        if st.input.is_some() {
            st.caret_on = !st.caret_on;
            changed = true;
        }
        if changed || st.dirty {
            st.dirty = false;
            return Some(build_frame(&mut st));
        }
        None
    };

    // 工具栏/列表/右侧栏输入（UI 线程；契约 §4：不做慢操作，ShellExecute 除外——
    // 与 C# 一致直接在 UI 线程调用，非阻塞）。
    // F5 或刷新按钮 → refresh_scan（本地重扫，Steam 检测放后台线程）。
    // 目录选择 → 文件夹对话框（UI 线程模态，与 C# ShowDialog 一致）。
    let f5_shared = Arc::clone(&shared);
    let f5_dir = trainer_dir.clone();
    let dir_store = Store::new(portable.data_dir());
    let portable_in = portable.clone();
    let on_input = move |ev: InputEvent| {
        let mut do_refresh = false;
        let mut do_pick_dir = false;
        let mut do_download: Option<(String, String, PathBuf)> = None;
        let mut do_fetch_cover: Option<(String, Option<String>)> = None;
        let mut do_manual_cover: Option<(String, String)> = None;
        {
            let mut st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(m) = st.modal.clone() {
                // DarkMsg 模态（C# ShowDialog：吞掉其余全部输入；✕/按钮/Enter/Esc 可关）。
                // 偏差：不支持标题栏拖拽（C# DarkWin.AddTitleBar 有拖拽）。
                match ev {
                    InputEvent::Click { x, y, client_w, client_h } => {
                        let lay = modal_layout(&m.text, m.yes_no, client_w, client_h);
                        let hit = lay.close.contains(x, y)
                            || lay.btns.iter().any(|b| b.contains(x, y));
                        if hit {
                            st.modal = None;
                            st.dirty = true;
                        }
                    }
                    InputEvent::Key(vk) if vk == 0x1B || vk == 0x0D => {
                        // Esc = CancelButton、Enter = AcceptButton（C# 4494-4503）
                        st.modal = None;
                        st.dirty = true;
                    }
                    InputEvent::Move { x, y, .. } => {
                        if st.mouse != Some((x, y)) {
                            st.mouse = Some((x, y));
                            st.dirty = true;
                        }
                    }
                    _ => {}
                }
            } else if st.input.is_some() {
                // 输入对话框（C# ShowDialog 语义：吞掉其余全部输入）。
                // 偏差（记入提交信息）：点击文本框不移动插入符；不支持选区编辑。
                match ev {
                    InputEvent::Key(vk) => {
                        if let Some(inp) = st.input.as_mut() {
                            let len = inp.text.chars().count();
                            match vk {
                                0x1B => {
                                    // Esc = CancelButton
                                    st.input = None;
                                    st.dirty = true;
                                }
                                0x0D => {
                                    // Enter = AcceptButton（提交逻辑在锁外）
                                    if let Some(d) = st.input.take() {
                                        let kw = d.text.trim().to_string();
                                        st.dirty = true;
                                        if !kw.is_empty() {
                                            if let Some(g) = st.sel_game.clone() {
                                                // C# 2139：关输入框后立即弹 ProgressForm
                                                st.busy = true;
                                                st.progress = Some(ProgressData {
                                                    title: "正在从 Steam 获取封面...".to_string(),
                                                    text: String::new(),
                                                    done: 0,
                                                    total: 1,
                                                });
                                                do_manual_cover = Some((g, kw));
                                            }
                                        }
                                    }
                                }
                                0x08 => {
                                    // Backspace：全选时清空，否则删插入符前一字符
                                    if inp.sel_all {
                                        inp.text.clear();
                                        inp.caret = 0;
                                        inp.sel_all = false;
                                    } else if inp.caret > 0 {
                                        let mut chars: Vec<char> = inp.text.chars().collect();
                                        chars.remove(inp.caret - 1);
                                        inp.text = chars.into_iter().collect();
                                        inp.caret -= 1;
                                    }
                                    st.dirty = true;
                                }
                                0x2E => {
                                    // Delete：删插入符处字符
                                    if inp.sel_all {
                                        inp.text.clear();
                                        inp.caret = 0;
                                        inp.sel_all = false;
                                    } else {
                                        let mut chars: Vec<char> = inp.text.chars().collect();
                                        if inp.caret < chars.len() {
                                            chars.remove(inp.caret);
                                            inp.text = chars.into_iter().collect();
                                        }
                                    }
                                    st.dirty = true;
                                }
                                0x25 => {
                                    // ←
                                    inp.sel_all = false;
                                    inp.caret = inp.caret.saturating_sub(1);
                                    st.dirty = true;
                                }
                                0x27 => {
                                    // →
                                    inp.sel_all = false;
                                    inp.caret = (inp.caret + 1).min(len);
                                    st.dirty = true;
                                }
                                0x24 => {
                                    // Home
                                    inp.sel_all = false;
                                    inp.caret = 0;
                                    st.dirty = true;
                                }
                                0x23 => {
                                    // End
                                    inp.sel_all = false;
                                    inp.caret = len;
                                    st.dirty = true;
                                }
                                _ => {}
                            }
                        }
                    }
                    InputEvent::Char(c) => {
                        if let Some(inp) = st.input.as_mut() {
                            if inp.sel_all {
                                inp.text.clear();
                                inp.caret = 0;
                                inp.sel_all = false;
                            }
                            let mut chars: Vec<char> = inp.text.chars().collect();
                            chars.insert(inp.caret, c);
                            inp.text = chars.into_iter().collect();
                            inp.caret += 1;
                            st.dirty = true;
                        }
                    }
                    InputEvent::Click { x, y, client_w, client_h } => {
                        let lay = input_layout(client_w, client_h);
                        if lay.close.contains(x, y) || lay.btn_cancel.contains(x, y) {
                            st.input = None;
                            st.dirty = true;
                        } else if lay.btn_ok.contains(x, y) {
                            if let Some(d) = st.input.take() {
                                let kw = d.text.trim().to_string();
                                st.dirty = true;
                                if !kw.is_empty() {
                                    if let Some(g) = st.sel_game.clone() {
                                        // C# 2139：关输入框后立即弹 ProgressForm
                                        st.busy = true;
                                        st.progress = Some(ProgressData {
                                            title: "正在从 Steam 获取封面...".to_string(),
                                            text: String::new(),
                                            done: 0,
                                            total: 1,
                                        });
                                        do_manual_cover = Some((g, kw));
                                    }
                                }
                            }
                        }
                        // 其他位置点击：吞掉（C# ShowDialog）
                    }
                    InputEvent::Move { x, y, .. } => {
                        if st.mouse != Some((x, y)) {
                            st.mouse = Some((x, y));
                            st.dirty = true;
                        }
                    }
                    _ => {}
                }
            } else if st.progress.is_some() {
                // 进度对话框（C# ProgressForm ShowDialog：仅 ✕/取消可点）。
                // 偏差：C# 取消只置 Canceled 不关框（等线程收尾），✕ 才关；
                // 这里两者都关框 + 解除 busy，工作线程结果到达时照常落盘。
                match ev {
                    InputEvent::Click { x, y, client_w, client_h } => {
                        let lay = progress_layout(client_w, client_h);
                        if lay.close.contains(x, y) || lay.btn_cancel.contains(x, y) {
                            st.progress = None;
                            st.busy = false;
                            st.dirty = true;
                        }
                    }
                    InputEvent::Key(vk) if vk == 0x1B => {
                        st.progress = None;
                        st.busy = false;
                        st.dirty = true;
                    }
                    InputEvent::Move { x, y, .. } => {
                        if st.mouse != Some((x, y)) {
                            st.mouse = Some((x, y));
                            st.dirty = true;
                        }
                    }
                    _ => {}
                }
            } else if st.busy {
                // C# WaitCursor：下载进行中忽略全部输入（偏差记入提交信息）
            } else {
            match ev {
                InputEvent::Key(vk) => {
                    if vk == 0x74 {
                        // VK_F5
                        do_refresh = true;
                    } else if st.toolbar.on_key(vk) {
                        st.dirty = true;
                    } else if vk == 0x0D {
                        // Enter = C# RunSelected
                        run_selected(&mut st);
                    } else if vk == 0x1B {
                        // Esc：先收右键菜单，再收排序弹层
                        if st.ctx_menu.take().is_some() || st.sort_open {
                            st.sort_open = false;
                            st.dirty = true;
                        }
                    }
                }
                InputEvent::RCtx { x, y, client_w: _, client_h } => {
                    // C#：菜单只挂在 lstGames（左面板数据区）；其他位置右键 = 关菜单
                    if st.sort_open {
                        st.sort_open = false;
                    }
                    st.ctx_menu = if x < LEFT_W && y >= game_list_top() && y < client_h - STATUS_H {
                        Some((x, y))
                    } else {
                        None
                    };
                    st.dirty = true;
                }
                InputEvent::Char(c) => {
                    if st.toolbar.on_char(c) {
                        st.dirty = true;
                    }
                }
                InputEvent::Click { x, y, client_w, client_h } => {
                    if let Some((mx, my)) = st.ctx_menu {
                        // 右键菜单已展开：任意点击先收菜单；命中行则执行动作（C# ContextMenuStrip）
                        st.ctx_menu = None;
                        st.dirty = true;
                        // 弹出位置 = 触发 RCtx 时记录的那次（与渲染同源 menu_layout）
                        let lay = menu_layout(&menu_items(), client_w, client_h, mx, my);
                        if let Some(i) = lay.hit(x, y) {
                            match i {
                                // 0 获取 / 更新封面（C# miCover 1189 → FetchCovers([g], true)）
                                0 => {
                                    if let Some(g) = st.sel_game.clone() {
                                        let cn = st
                                            .rows
                                            .iter()
                                            .find(|r| r.game == g)
                                            .and_then(|r| r.cn.clone());
                                        if f5_dir.is_some() {
                                            st.busy = true;
                                            st.progress = Some(ProgressData {
                                                title: "正在从 Steam 获取封面...".to_string(),
                                                text: String::new(),
                                                done: 0,
                                                total: 1,
                                            });
                                            do_fetch_cover = Some((g, cn));
                                        }
                                        // C# rootPath 恒存在；Rust 未设置目录时不动作（偏差记提交信息）
                                    }
                                }
                                // 1 手动输入名称获取封面...（C# miCoverManual → FetchCoverManual 2055）
                                1 => {
                                    if let Some(g) = st.sel_game.clone() {
                                        let cn = st
                                            .rows
                                            .iter()
                                            .find(|r| r.game == g)
                                            .and_then(|r| r.cn.clone());
                                        // C# 2070：cn 有效且 ≠ game → “cn（game）”，否则 “game”
                                        let disp = match &cn {
                                            Some(c) if c != &g => format!("{c}（{g}）"),
                                            _ => g.clone(),
                                        };
                                        st.input = Some(InputData {
                                            caption: "手动获取封面".to_string(),
                                            title: format!("为“{disp}”获取封面"),
                                            hint: "输入在 Steam 商店能搜到的游戏名称（英文/中文均可）：".to_string(),
                                            text: cn.clone().unwrap_or_else(|| g.clone()),
                                            caret: 0,
                                            sel_all: true,
                                        });
                                        st.dirty = true;
                                    }
                                }
                                // 2 下载最新版修改器（C# DownloadLatest 3264）
                                2 => {
                                    if let Some(g) = st.sel_game.clone() {
                                        let link = st
                                            .fling
                                            .get(&g)
                                            .map(|f| f.link.clone())
                                            .unwrap_or_default();
                                        if link.is_empty() {
                                            st.modal = Some(ModalData {
                                                caption: "下载修改器".to_string(),
                                                text: NO_UPDATE_MSG.to_string(),
                                                yes_no: false,
                                                warn: false,
                                            });
                                        } else {
                                            let folder = st
                                                .rows
                                                .iter()
                                                .find(|r| r.game == g)
                                                .map(|r| r.folder.clone());
                                            match folder {
                                                Some(folder) if folder.is_dir() => {
                                                    st.busy = true;
                                                    do_download = Some((g, link, folder));
                                                }
                                                _ => {
                                                    st.modal = Some(ModalData {
                                                        caption: "下载修改器".to_string(),
                                                        text: "找不到游戏文件夹。".to_string(),
                                                        yes_no: false,
                                                        warn: true,
                                                    });
                                                }
                                            }
                                        }
                                    }
                                }
                                // 3 打开 FLiNG 修改器页面（C# 1240-1254：无缓存链接 → 信息弹窗）
                                3 => {
                                    if let Some(g) = st.sel_game.clone() {
                                        let link = st
                                            .fling
                                            .get(&g)
                                            .map(|f| f.link.clone())
                                            .unwrap_or_default();
                                        if link.is_empty() {
                                            st.modal = Some(ModalData {
                                                caption: "修改器管理器".to_string(),
                                                text: NO_UPDATE_MSG.to_string(),
                                                yes_no: false,
                                                warn: false,
                                            });
                                        } else if let Err(e) =
                                            tm_platform::win::shell::open_url(&link)
                                        {
                                            eprintln!("打开 FLiNG 页面失败: {e}");
                                        }
                                    }
                                }
                                // 4 打开修改器文件夹（C# 1195-1208：explorer /select 首个文件）
                                4 => {
                                    if let Some(g) = st.sel_game.clone() {
                                        if let Some(p) = st
                                            .rows
                                            .iter()
                                            .find(|r| r.game == g)
                                            .and_then(|r| r.paths.first().cloned())
                                        {
                                            if let Err(e) = tm_platform::win::shell::select_in_explorer(
                                                &p.to_string_lossy(),
                                            ) {
                                                eprintln!("打开文件夹失败: {e}");
                                            }
                                        }
                                    }
                                }
                                // 5 打开游戏目录（C# 1257-1277：FindGameDir → explorer；找不到 → 信息弹窗）
                                5 => {
                                    if let Some(g) = st.sel_game.clone() {
                                        let cn = st
                                            .rows
                                            .iter()
                                            .find(|r| r.game == g)
                                            .and_then(|r| r.cn.clone());
                                        let sid = st
                                            .steam_cache
                                            .get(&g)
                                            .filter(|s| !s.is_empty() && s.as_str() != "-")
                                            .cloned();
                                        let roots = st.snap.custom_dirs.clone();
                                        let found = tm_platform::win::detect::find_game_dir(
                                            &g,
                                            cn.as_deref(),
                                            sid.as_deref(),
                                            &roots,
                                        );
                                        match found {
                                            Some(dir) if dir.is_dir() => {
                                                if let Err(e) = tm_platform::win::shell::open_folder(
                                                    &dir.to_string_lossy(),
                                                ) {
                                                    eprintln!("打开游戏目录失败: {e}");
                                                }
                                            }
                                            _ => {
                                                st.modal = Some(ModalData {
                                                    caption: "修改器管理器".to_string(),
                                                    text: format!(
                                                        "未找到「{g}」的安装目录。\n\n\
                                                         已检查：Steam 安装记录、Epic 安装记录、\
                                                         “安装路径”中登记目录（含其下 Epic Games 文件夹）。\n\
                                                         如果游戏放在其他位置，请先点“安装路径”登记其所在目录。"
                                                    ),
                                                    yes_no: false,
                                                    warn: false,
                                                });
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    } else if y < TOOLBAR_H {
                        let lay = ToolbarLayout::compute(client_w);
                        match lay.hit(x, y, st.toolbar.date_open) {
                            Some(t) => match st.toolbar.click(t) {
                                ToolbarAction::Refresh => do_refresh = true,
                                ToolbarAction::PickDir => do_pick_dir = true,
                                ToolbarAction::OpenFling => {
                                    let _ = tm_platform::win::shell::open_url("https://flingtrainer.com/");
                                }
                                _ => st.dirty = true,
                            },
                            None => {
                                if st.toolbar.click_outside() {
                                    st.dirty = true;
                                }
                            }
                        }
                    } else {
                        // 点工具栏外 → 关搜索焦点/日期下拉
                        if st.toolbar.click_outside() {
                            st.dirty = true;
                        }
                        // 滚动条命中（C# DarkVScroll.OnMouseDown）：thumb 拖拽 / 槽页跳
                        if sb_hit(&mut st, x, y, client_w, client_h) {
                            st.dirty = true;
                        } else {
                        let mut consumed = false;
                        // 排序弹层比工具条高出一截，sort_open 时命中区域一并放宽
                        let rb_bottom =
                            TOOLBAR_H + RIGHTBAR_H + if st.sort_open { 4.0 * 28.0 } else { 0.0 };
                        if x >= RIGHT_X && y < rb_bottom {
                            // 右侧工具条（运行/打开文件夹/排序）
                            consumed = true;
                            let tiles = st.sel_game.is_none();
                            let lay = RightBarLayout::compute(tiles, RIGHT_X, TOOLBAR_H);
                            match lay.hit(x, y, st.sort_open) {
                                Some(RightTarget::Run) => run_selected(&mut st),
                                Some(RightTarget::OpenDir) => open_dir_selected(&mut st),
                                Some(RightTarget::SortCombo) => {
                                    st.sort_open = !st.sort_open;
                                    st.dirty = true;
                                }
                                Some(RightTarget::SortItem(i)) => {
                                    st.sort_idx = i;
                                    st.sort_open = false;
                                    st.sel_file = None;
                                    st.scroll_right = 0.0;
                                    st.dirty = true;
                                }
                                None => {
                                    if st.sort_open {
                                        st.sort_open = false;
                                        st.dirty = true;
                                    }
                                }
                            }
                        } else if st.sort_open {
                            st.sort_open = false;
                            st.dirty = true;
                        }
                        if !consumed {
                            if x < LEFT_W {
                                // 左侧游戏列表：0 = 全部游戏（回图块视图）
                                if y >= game_list_top() {
                                    let count = st.vis_games.len() + 1;
                                    if let Some(i) = game_index_at(y, st.scroll_left, count) {
                                        st.sel_game = if i == 0 {
                                            None
                                        } else {
                                            Some(st.vis_games[i - 1].clone())
                                        };
                                        st.sel_file = None;
                                        st.scroll_right = 0.0;
                                        st.dirty = true;
                                    }
                                }
                            } else {
                                // 右侧内容区：图块/列表行选中
                                let tiles = st.sel_game.is_none();
                                if tiles {
                                    let panel_w = client_w - RIGHT_X;
                                    let count = st.vis_games.len();
                                    if let Some(i) =
                                        tile_index_at(RIGHT_X, panel_w, x, y, st.scroll_right, count)
                                    {
                                        st.sel_game = Some(st.vis_games[i].clone());
                                        st.sel_file = None;
                                        st.dirty = true;
                                    }
                                } else {
                                    let count = st.list_paths.len();
                                    if let Some(i) = file_index_at(y, st.scroll_right, count) {
                                        st.sel_file = Some(i);
                                        st.dirty = true;
                                    }
                                }
                            }
                        }
                        } // end sb_hit else
                    }
                }
                InputEvent::DblClick { x, y } => {
                    if x < LEFT_W && y >= game_list_top() {
                        // 左列表双击 → 打开 FLiNG 页面（C# OpenFlingPage）
                        let count = st.vis_games.len() + 1;
                        if let Some(i) = game_index_at(y, st.scroll_left, count) {
                            if i > 0 {
                                open_fling_page(&st, &st.vis_games[i - 1]);
                            }
                        }
                    } else if x >= RIGHT_X && st.sel_game.is_some() {
                        // 列表行双击 → 运行（C# lvFiles 双击）
                        let count = st.list_paths.len();
                        if let Some(i) = file_index_at(y, st.scroll_right, count) {
                            if let Some(p) = st.list_paths.get(i) {
                                let _ = tm_platform::win::shell::run_trainer(
                                    &p.to_string_lossy(),
                                    false,
                                );
                            }
                        }
                    }
                }
                InputEvent::Scroll { x, y, dy, client_w, client_h } => {
                    if x < LEFT_W && y > TOOLBAR_H {
                        let count = st.vis_games.len() + 1;
                        let content_h = count as f32 * GAME_ITEM_H;
                        let view_h = client_h - game_list_top() - STATUS_H;
                        st.scroll_left = clamp_scroll(st.scroll_left + dy, content_h, view_h);
                        st.dirty = true;
                    } else if x >= RIGHT_X && y > TOOLBAR_H && y < client_h - STATUS_H {
                        let tiles = st.sel_game.is_none();
                        let count = if tiles {
                            st.vis_games.len()
                        } else {
                            st.list_paths.len()
                        };
                        let content_h = if tiles {
                            let (cols, _, chh) = tiles_geom(client_w - RIGHT_X);
                            if count == 0 || cols == 0 {
                                0.0
                            } else {
                                let rows_n = count.div_ceil(cols);
                                MARGIN * 2.0 + rows_n as f32 * chh + (rows_n - 1) as f32 * GAP
                            }
                        } else {
                            FILE_HEADER_H + count as f32 * FILE_ROW_H
                        };
                        let view_h = client_h - TOOLBAR_H - RIGHTBAR_H - STATUS_H;
                        st.scroll_right = clamp_scroll(st.scroll_right + dy, content_h, view_h);
                        st.dirty = true;
                    }
                }
                InputEvent::Move { x, y, client_w: _, client_h } => {
                    // thumb 拖拽（C# DarkVScroll.OnMouseMove）：绝对映射，出界夹取
                    if let Some((side, off)) = st.drag_sb {
                        if side == 0 {
                            let count = st.vis_games.len() + 1;
                            let y0 = game_list_top();
                            let vh = client_h - STATUS_H - y0;
                            st.scroll_left = sb_drag(st.scroll_left, off, y, vh, GAME_ITEM_H, count);
                        } else {
                            let count = st.list_paths.len();
                            let y0 = TOOLBAR_H + RIGHTBAR_H;
                            let vh = client_h - STATUS_H - y0;
                            st.scroll_right = sb_drag(st.scroll_right, off, y, vh, FILE_ROW_H, count);
                        }
                    }
                    // 悬停高亮：位置变化才重绘（渲染层按坐标自算命中）
                    if st.mouse != Some((x, y)) {
                        st.mouse = Some((x, y));
                        st.dirty = true;
                    }
                }
                InputEvent::Up { .. } => {
                    // 松开左键 → 结束 thumb 拖拽（C# DarkVScroll.OnMouseUp）
                    if st.drag_sb.take().is_some() {
                        st.dirty = true;
                    }
                }
                InputEvent::Leave => {
                    if st.mouse.take().is_some() {
                        st.dirty = true;
                    }
                }
            }
            } // else（非模态/非忙）
        }
        if do_refresh {
            if let Some(dir) = f5_dir.clone() {
                refresh_scan(&f5_shared, &dir, writable, &f5_tx);
            }
        }
        if do_pick_dir {
            // 初始目录 = 当前目录（C# SelectedPath=rootPath）
            let initial = {
                let st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
                st.root_path.clone()
            };
            let init_str = initial.as_ref().map(|p| p.to_string_lossy().into_owned());
            if let Some(p) =
                tm_platform::win::shell::pick_folder("选择修改器所在文件夹", init_str.as_deref())
            {
                apply_dir_change(&f5_shared, &dir_store, &portable_in, writable, &f5_tx, PathBuf::from(p));
            }
        }
        if let Some((game, link, folder)) = do_download {
            // C# DownloadLatest 3295：WaitCursor（此处 = busy 标志）+ 工作线程下载。
            // 偏差：C# 在 UI 线程同步 curl 下载；这里走后台线程不冻结界面。
            let tx_dl = menu_tx.clone();
            std::thread::spawn(move || {
                let res = match http::HttpFetcher::new() {
                    Ok(f) => updates::download_latest(&f, &link, &folder),
                    Err(e) => Err(format!(
                        "下载出错：{e}\n可以右键“打开 FLiNG 修改器页面”手动下载。"
                    )),
                };
                let _ = tx_dl.send(UiEvent::Download(game, res));
            });
        }
        if let Some((game, cn)) = do_fetch_cover {
            // C# miCover：ProgressForm + 后台线程 FetchCovers（单游戏、强制）。
            let tx_c = menu_tx.clone();
            let dir = f5_dir.clone().unwrap_or_default();
            std::thread::spawn(move || {
                let names: Vec<(String, String)> = match http::HttpFetcher::new() {
                    Ok(f) => {
                        let cdir = covers::covers_dir(&dir);
                        let mut ids = covers::load_cover_ids(&covers::cover_ids_path(&cdir));
                        let pairs = [(game.clone(), cn)];
                        let (_done, _ok, names) = covers::fetch_covers(
                            &f,
                            &cdir,
                            &pairs,
                            true,
                            std::mem::take(&mut ids),
                            &|_d, _g, _ok| {},
                        );
                        names
                    }
                    Err(_) => Vec::new(),
                };
                let _ = tx_c.send(UiEvent::CoverBatch(names));
            });
        }
        if let Some((game, kw)) = do_manual_cover {
            // C# FetchCoverManual 2141-2150：后台线程 TryFetchSteamCover。
            let tx_m = menu_tx.clone();
            let dir = f5_dir.clone().unwrap_or_default();
            std::thread::spawn(move || {
                let ok = match http::HttpFetcher::new() {
                    Ok(f) => {
                        let cdir = covers::covers_dir(&dir);
                        let mut ids = covers::load_cover_ids(&covers::cover_ids_path(&cdir));
                        covers::try_fetch_steam_cover(&f, &cdir, &game, &kw, &mut ids).is_some()
                    }
                    Err(_) => false,
                };
                let _ = tx_m.send(UiEvent::ManualCover(game, kw, ok));
            });
        }
    };

    run_live(initial, dark_title, !serve, poll, on_input)
}

/// F5 / 工具栏刷新按钮（C# btnRefresh 655：清封面缓存 → 重扫 → PruneNegativeCache → StartPlatformScan）。
/// UI 线程内调用：只做本地重扫与调度，Steam 检测放后台线程（契约 §4）。
fn refresh_scan(
    shared: &Arc<Mutex<UiState>>,
    dir: &Path,
    writable: bool,
    tx: &crossbeam_channel::Sender<UiEvent>,
) {
    // 负缓存清理（C# PruneNegativeCache 2618），内存里的 "-" 条目同步清掉
    if writable {
        if let Ok(t) = std::fs::read_to_string(dir.join("_steam_apps.txt")) {
            let _ = std::fs::write(dir.join("_steam_apps.txt"), updates::prune_negative(&t));
        }
    }
    {
        let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
        st.steam_cache.retain(|_, v| v != "-");
    }
    // 重扫 + 重建行（封面从磁盘重读 = C# coverCache.Clear() 等价）
    let scanned = library::scan(dir);
    let (cache, snap, old_cn) = {
        let st = shared.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.steam_cache.clone(),
            st.snap.clone(),
            st.rows.iter().map(|r| (r.game.clone(), r.cn.clone())).collect::<BTreeMap<_, _>>(),
        )
    };
    let covers_d = covers::covers_dir(dir);
    let mut new_rows = Vec::new();
    for g in scanned {
        let cn = old_cn.get(&g.game).cloned().flatten();
        let platform = detect(&g.game, cn.as_deref(), cache.get(&g.game).map(|s| s.as_str()), &snap);
        let cover = load_cover(&covers_d, &g.game);
        let local_max = g.entries.iter().map(|e| e.modified).max().unwrap_or_else(epoch);
        let size = g.total_size();
        let files: Vec<(String, u64)> =
            g.entries.iter().map(|e| (e.name.clone(), e.size)).collect();
        let paths: Vec<PathBuf> = g.entries.iter().map(|e| e.path.clone()).collect();
        let file_times: Vec<chrono::NaiveDateTime> =
            g.entries.iter().map(|e| e.modified).collect();
        let folder = g
            .entries
            .first()
            .and_then(|e| e.path.parent())
            .map(|p| p.to_path_buf())
            .unwrap_or_default();
        new_rows.push(Row {
            game: g.game,
            cn,
            platform,
            size,
            local_max,
            cover,
            files,
            paths,
            file_times,
            folder,
        });
    }
    {
        let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
        st.rows = new_rows;
        st.dirty = true;
    }
    // 平台检测刷新（C# StartPlatformScan 2635：后台线程）
    let shared3 = Arc::clone(shared);
    let tx3 = tx.clone();
    let dir3 = dir.to_path_buf();
    let today_s = Local::now().format("%Y-%m-%d").to_string();
    std::thread::spawn(move || {
        if let Ok(fetcher) = http::HttpFetcher::new() {
            steam_refresh_work(&fetcher, &shared3, &dir3, &today_s, writable);
        }
        let _ = tx3.send(UiEvent::Detected);
    });
}

/// 目录选择确认（C# ChangeDir 1300 附近：rootPath=新值 → 清 coverCache →
/// SaveIni → Scan → StartPlatformScan）。Rust 侧持久化走 config.json（Store），
/// 等价替代 C# 的 TrainerManager.ini Root= 键。
fn apply_dir_change(
    shared: &Arc<Mutex<UiState>>,
    store: &Store,
    portable: &Portable,
    writable: bool,
    tx: &crossbeam_channel::Sender<UiEvent>,
    new_dir: PathBuf,
) {
    let abs = new_dir.canonicalize().unwrap_or(new_dir);
    if !abs.is_dir() {
        return;
    }
    // 持久化（C# SaveIni）：双形态目录引用，盘符漂移可恢复
    if writable {
        let (mut cfg, _) = store.load();
        cfg.trainer_dir = Some(automation::dir_ref(&abs, portable));
        let _ = store.save(&cfg);
    }
    // 新目录下的标记/更新缓存重载（C# Scan 前 rootPath 已切换）
    {
        let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
        st.root = abs.to_string_lossy().to_string();
        st.root_path = Some(abs.clone());
        st.marks = std::fs::read_to_string(abs.join("_recent_marks.txt"))
            .ok()
            .map(|t| parse_marks(&t))
            .unwrap_or_default();
        st.fling = std::fs::read_to_string(abs.join("_fling_updates.txt"))
            .ok()
            .map(|t| updates::load_fling_cache_from_text(&t))
            .unwrap_or_default();
        let today = Local::now().date_naive();
        st.steam_cache = std::fs::read_to_string(abs.join("_steam_apps.txt"))
            .ok()
            .map(|t| {
                updates::load_steam_appids_text(&t, &today.format("%Y-%m-%d").to_string())
            })
            .unwrap_or_default();
        // 目录换了，选中项与滚动位置全部复位（C# Scan 后列表重建）
        st.sel_game = None;
        st.sel_file = None;
        st.scroll_left = 0.0;
        st.scroll_right = 0.0;
        st.sort_open = false;
        st.dirty = true;
    }
    refresh_scan(shared, &abs, writable, tx);
}

/// `--settings` 模式：构建最小 HostCtx（不扫描、无快照），运行设置窗口。
fn run_settings_mode(
    portable: Portable,
    cfg: &tm_core::config::Config,
    trainer_dir: Option<PathBuf>,
    writable: bool,
    theme: Theme,
) -> Result<(), String> {
    let install_dirs = cfg
        .install_dirs
        .iter()
        .filter_map(|r| {
            resolve_dir(
                Path::new(&r.absolute),
                r.portable_rel.as_deref().map(Path::new),
                &portable.root,
            )
        })
        .collect();
    let plugins: Vec<(String, PathBuf)> = plugins::discover(&portable.plugins_dir())
        .into_iter()
        .map(|p| (p.name.clone(), p.path.clone()))
        .collect();
    let fetcher =
        http::HttpFetcher::new().map_err(|e| format!("网络初始化失败: {e}"))?;
    let host = host::HostCtx {
        root: portable.root.clone(),
        data_dir: portable.data_dir(),
        plugins_dir: portable.plugins_dir(),
        writable,
        theme,
        trainer_dir,
        install_dirs,
        rows: Vec::new(),
        steam_installed_count: 0,
        epic_names: Vec::new(),
        custom_dirs: Vec::new(),
        plugins,
        fetcher: Arc::new(fetcher),
    };
    match settings::run(host) {
        Ok(()) => Ok(()),
        Err(e) => {
            settings::show_error(&e);
            Err(e)
        }
    }
}

fn epoch() -> chrono::NaiveDateTime {
    chrono::NaiveDate::from_ymd_opt(1970, 1, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap()
}

fn load_cover(covers_dir: &Path, game: &str) -> Option<image::RgbaImage> {
    let base = sanitize_file_name(game);
    for ext in ["jpg", "png"] {
        let p = covers_dir.join(format!("{base}.{ext}"));
        if let Ok(bytes) = std::fs::read(&p) {
            if let Some(img) = decode(&bytes) {
                return Some(img);
            }
        }
    }
    None
}

/// Steam appid 刷新工作体（启动线程与 F5 刷新共用；C# `DetectPlatforms` 2651）。
/// 本地装了 Steam 才查；有变化时重算平台并写回 `_steam_apps.txt`。
fn steam_refresh_work(
    fetcher: &http::HttpFetcher,
    shared: &Arc<Mutex<UiState>>,
    dir: &Path,
    today_s: &str,
    writable: bool,
) {
    let has_steam = { shared.lock().unwrap_or_else(|e| e.into_inner()).snap.steam_installed_ids.len() > 0 };
    if !has_steam {
        return;
    }
    let (new_cache, dirty) = {
        let st = shared.lock().unwrap_or_else(|e| e.into_inner());
        let items: Vec<(String, Option<String>)> = st
            .rows
            .iter()
            .map(|r| (r.game.clone(), r.cn.clone()))
            .collect();
        steam::refresh_cache(fetcher, &items, &st.steam_cache, today_s)
    };
    if dirty {
        let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
        let snap = st.snap.clone();
        for row in &mut st.rows {
            row.platform = detect(
                &row.game,
                row.cn.as_deref(),
                new_cache.get(&row.game).map(|s| s.as_str()),
                &snap,
            );
        }
        st.steam_cache = new_cache.clone();
        st.dirty = true;
        if writable {
            let _ = std::fs::write(
                dir.join("_steam_apps.txt"),
                updates::render_steam_appids(&new_cache, today_s),
            );
        }
    }
}

/// C# `SaveGameName` 444：写 GameNames.txt（UTF8 BOM + CRLF）并同步内存映射；
/// 与现有值（含内置映射）相同则跳过。CLI 封面抓取用。
fn save_game_names(
    root: &Path,
    mem: &mut BTreeMap<String, String>,
    builtin: &BTreeMap<String, String>,
    names: &[(String, String)],
) {
    if names.is_empty() {
        return;
    }
    let path = root.join("GameNames.txt");
    let mut content = std::fs::read_to_string(&path)
        .map(|t| t.trim_start_matches('\u{FEFF}').to_string())
        .unwrap_or_default();
    let mut changed = false;
    for (en, cn) in names {
        let current = lookup_cn(mem, en).or_else(|| lookup_cn(builtin, en));
        if current == Some(cn.as_str()) {
            continue;
        }
        content = tm_core::game_names::upsert_game_names_txt(Some(&content), en, cn);
        mem.insert(en.clone(), cn.clone());
        changed = true;
    }
    if changed {
        let _ = std::fs::write(&path, format!("\u{FEFF}{content}"));
    }
}

/// 封面获取完成回调：把 (游戏, 中文名) 持久化进 GameNames.txt
/// （C# SaveGameName/SaveGameNames）。用一次性内存表——save_game_names
/// 自带读取文件最新内容比对，无需常驻映射。
fn save_cover_names(root: &Path, names: &[(String, String)]) {
    let mut mem: BTreeMap<String, String> = BTreeMap::new();
    let builtin = builtin_cn_map();
    save_game_names(root, &mut mem, &builtin, names);
}

/// 排序键（C# 3851-3869 比较器的输入投影）。
fn order_info<'a>(
    r: &'a Row,
    marks: &BTreeMap<String, (BadgeKind, chrono::NaiveDate)>,
    fling: &BTreeMap<String, FlingInfo>,
    today: chrono::NaiveDate,
) -> GameOrderInfo<'a> {
    GameOrderInfo {
        game: &r.game,
        installed: r.platform.is_some(),
        has_fresh_mark: r.game != tm_core::model::UNSORTED
            && marks
                .get(&r.game)
                .map(|&(_, d)| is_fresh(d, today))
                .unwrap_or(false),
        has_unseen_update: fling
            .get(&r.game)
            .map(|f| f.has_update && !f.seen)
            .unwrap_or(false),
    }
}

/// 极简 URL 查询转义（C# EscapeDataString 的安全子集：字母数字与 -_.~ 原样）。
fn esc_query(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// C# `RunSelected`/`RunEntry` 4064：选中条目；无选中时取当前游戏中修改时间最新者。
/// ShellExecute 非阻塞，可在 UI 线程直接调用（与 C# 一致）。
fn run_selected(st: &mut UiState) {
    let path = if let Some(i) = st.sel_file {
        st.list_paths.get(i).cloned()
    } else if let Some(g) = &st.sel_game {
        st.cur_flat
            .iter()
            .filter(|(fg, _, _)| fg == g)
            .max_by_key(|(_, _, m)| *m)
            .map(|(_, p, _)| p.clone())
    } else {
        None
    };
    if let Some(p) = path {
        if let Err(e) = tm_platform::win::shell::run_trainer(&p.to_string_lossy(), false) {
            eprintln!("启动修改器失败: {e}");
        }
    }
}

/// C# `OpenFolder` 4095：资源管理器中定位当前条目；无选中不做任何事。
fn open_dir_selected(st: &mut UiState) {
    if let Some(p) = st.sel_file.and_then(|i| st.list_paths.get(i).cloned()) {
        if let Err(e) = tm_platform::win::shell::select_in_explorer(&p.to_string_lossy()) {
            eprintln!("打开文件夹失败: {e}");
        }
    }
}

/// C# `OpenFlingPage` 3366：有缓存的 FLiNG 页面链接就直接打开，否则按游戏名搜索。
fn open_fling_page(st: &UiState, game: &str) {
    let url = match st.fling.get(game) {
        Some(fi) if !fi.link.is_empty() => fi.link.clone(),
        _ => format!("https://flingtrainer.com/?s={}", esc_query(game)),
    };
    if let Err(e) = tm_platform::win::shell::open_url(&url) {
        eprintln!("打开 FLiNG 页面失败: {e}");
    }
}

/// 滚动条命中（C# DarkVScroll.OnMouseDown 116-127）：
/// thumb 上按下 → 开始拖拽（记录按下点偏移）；槽上按下 → 以点击处为中心页跳。
/// 返回 true = 已被滚动条消费（不再做列表选中）。
fn sb_hit(st: &mut UiState, x: f32, y: f32, client_w: f32, client_h: f32) -> bool {
    let bot = client_h - STATUS_H;
    // 左游戏列表（含"全部游戏"行；数据区 = 标题条下 ~ 状态栏上）
    let ltop = game_list_top();
    if x >= LEFT_W - SB_W && x < LEFT_W && y >= ltop && y < bot {
        let count = st.vis_games.len() + 1;
        let vh = bot - ltop;
        if let Some(g) = sb_geom(vh, GAME_ITEM_H, count, st.scroll_left) {
            let ty = ltop + g.thumb_y;
            if y >= ty && y <= ty + g.thumb_len {
                st.drag_sb = Some((0, y - ty));
            } else {
                st.scroll_left = sb_jump(st.scroll_left, y - ltop, vh, GAME_ITEM_H, count);
            }
            return true;
        }
    }
    // 右文件列表（仅列表视图；数据区 = rightbar 下 ~ 状态栏上）
    if st.sel_game.is_some() && x >= client_w - SB_W && y >= TOOLBAR_H + RIGHTBAR_H && y < bot {
        let count = st.list_paths.len();
        let y0 = TOOLBAR_H + RIGHTBAR_H;
        let vh = bot - y0;
        if let Some(g) = sb_geom(vh, FILE_ROW_H, count, st.scroll_right) {
            let ty = y0 + g.thumb_y;
            if y >= ty && y <= ty + g.thumb_len {
                st.drag_sb = Some((1, y - ty));
            } else {
                st.scroll_right = sb_jump(st.scroll_right, y - y0, vh, FILE_ROW_H, count);
            }
            return true;
        }
    }
    false
}

/// 数据 → 渲染快照（C# `ApplyFilter` 3800-3870 全流程：平铺→筛选→排序→
/// 分组计数→游戏列表排序→图块/文件列表→状态栏）。
/// 同时把交互所需的映射（vis_games/cur_flat/list_paths、选中项夹取）写回 st。
fn build_frame(st: &mut UiState) -> FrameSnapshot {
    let now = Local::now();
    let today = now.date_naive();

    // ---- 读取阶段（只借 st 的字段算出全部展示数据） ----
    let (left_items, items, list, vis_games, cur_flat, list_paths, gl_len, flat_len, left_sel) = {
        let rows = &st.rows;
        let marks = &st.marks;
        let fling = &st.fling;
        let tb = &st.toolbar;

        // 1. 平铺 + 筛选（C# 3814-3822：时间 ∈ [from, now+1d]；搜索词小写子串匹配 游戏/文件名）
        let q = tb.query.trim().to_lowercase();
        let from = tb.date.from_at(now);
        let to = (now + chrono::Duration::days(1)).naive_local();
        let row_lc: Vec<String> = rows.iter().map(|r| r.game.to_lowercase()).collect();
        let mut flat: Vec<(usize, usize)> = Vec::new();
        for (ri, r) in rows.iter().enumerate() {
            for fi in 0..r.files.len() {
                if let Some(from) = from {
                    let m = r.file_times[fi];
                    if m < from || m > to {
                        continue;
                    }
                }
                if !q.is_empty()
                    && !row_lc[ri].contains(&q)
                    && !r.files[fi].0.to_lowercase().contains(&q)
                {
                    continue;
                }
                flat.push((ri, fi));
            }
        }

        // 2. 排序（C# 3824-3830，cmbSort）
        let mode = sort_mode_from_idx(st.sort_idx);
        flat.sort_by(|a, b| {
            let (ma, mb) = (rows[a.0].file_times[a.1], rows[b.0].file_times[b.1]);
            match mode {
                SortMode::Name => rows[a.0].files[a.1].0
                    .to_lowercase()
                    .cmp(&rows[b.0].files[b.1].0.to_lowercase()),
                SortMode::TimeDesc => mb.cmp(&ma),
                SortMode::TimeAsc => ma.cmp(&mb),
                SortMode::SizeDesc => rows[b.0].files[b.1].1.cmp(&rows[a.0].files[a.1].1),
            }
        });

        // 3. 按游戏计数 + 游戏列表排序（C# 3834-3846）
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        let mut game_row: BTreeMap<&str, usize> = BTreeMap::new();
        for (ri, _) in &flat {
            let g = rows[*ri].game.as_str();
            *counts.entry(g).or_insert(0) += 1;
            game_row.entry(g).or_insert(*ri);
        }
        let mut gl: Vec<usize> = counts.keys().map(|g| game_row[g]).collect();
        gl.sort_by(|&i, &j| {
            game_order_cmp(
                &order_info(&rows[i], marks, fling, today),
                &order_info(&rows[j], marks, fling, today),
            )
        });
        let vis_games: Vec<String> = gl.iter().map(|&gi| rows[gi].game.clone()).collect();

        // 4. 保留原选中游戏；已不在结果中则回退"全部游戏"（C# 3849-3858）
        let sel_game = st
            .sel_game
            .clone()
            .filter(|g| counts.contains_key(g.as_str()));
        let tiles_mode = sel_game.is_none();

        // 5. 左侧游戏列表（首项"全部游戏 (n)"，C# 3852-3858 + GameListBox 4107+）
        let mut left_items = vec![GameItem {
            title: "全部游戏".to_string(),
            cn: None,
            count: flat.len(),
            installed: true,
            is_all: true,
            mark: None,
            cover: None,
        }];
        for &gi in &gl {
            let r = &rows[gi];
            let mark = marks.get(&r.game).and_then(|&(k, d)| {
                if is_fresh(d, today) {
                    Some((k == BadgeKind::Upd, d.format("%m-%d").to_string()))
                } else {
                    None
                }
            });
            left_items.push(GameItem {
                title: r.game.clone(),
                cn: r.cn.clone(),
                count: counts[r.game.as_str()],
                installed: r.platform.is_some(),
                is_all: false,
                mark,
                cover: r.cover.clone(),
            });
        }
        let left_sel = sel_game
            .as_ref()
            .and_then(|g| left_items.iter().position(|it| !it.is_all && it.title == *g));

        // 6. 图块视图（sel_game = None 时；构造逻辑与原版一致）
        let items: Vec<TileItem> = if tiles_mode {
            gl.iter()
                .map(|&gi| {
                    let r = &rows[gi];
                    let badge = match fling.get(&r.game) {
                        Some(fi) if fi.has_update && !fi.seen => Some(BadgeKind::Upd),
                        _ => marks.get(&r.game).and_then(|&(k, d)| {
                            if is_fresh(d, today) {
                                Some(k)
                            } else {
                                None
                            }
                        }),
                    };
                    let mut sub = Vec::new();
                    if let Some(cn) = &r.cn {
                        sub.push(cn.clone());
                    }
                    if let Some(p) = r.platform {
                        sub.push(p.as_str().to_string());
                    }
                    sub.push(format_size(r.size));
                    TileItem {
                        title: r.game.clone(),
                        subtitle: Some(sub.join(" · ")),
                        installed: r.platform.is_some(),
                        badge,
                        cover: r.cover.clone(),
                    }
                })
                .collect()
        } else {
            Vec::new()
        };

        // 7. 文件列表视图（sel_game = Some 时；"新"标记基于未过滤全组的最新时间，C# 856-860）
        let (list, list_paths) = match sel_game {
            Some(ref g) => {
                let r = rows.iter().find(|r| &r.game == g);
                let max_m = r
                    .map(|r| r.file_times.iter().max().copied().unwrap_or_else(epoch))
                    .unwrap_or_else(epoch);
                let n_all = r.map(|r| r.files.len()).unwrap_or(0);
                let mut out = Vec::new();
                let mut paths = Vec::new();
                for &(ri, fi) in &flat {
                    let r = &rows[ri];
                    if r.game != *g {
                        continue;
                    }
                    out.push(FileRow {
                        name: r.files[fi].0.clone(),
                        modified: r.file_times[fi].format("%Y-%m-%d %H:%M").to_string(),
                        size: format_size(r.files[fi].1),
                        game: r.game.clone(),
                        latest: is_latest_of_game(n_all, r.file_times[fi], max_m),
                        installed: r.platform.is_some(),
                        cover: r.cover.clone(),
                    });
                    paths.push(r.paths[fi].clone());
                }
                (Some(out), paths)
            }
            None => (None, Vec::new()),
        };

        // 8. 动作回退数据（C# `current` 的平铺投影）
        let cur_flat: Vec<(String, PathBuf, chrono::NaiveDateTime)> = flat
            .iter()
            .map(|&(ri, fi)| {
                (
                    rows[ri].game.clone(),
                    rows[ri].paths[fi].clone(),
                    rows[ri].file_times[fi],
                )
            })
            .collect();

        let gl_len = gl.len();
        let flat_len = flat.len();
        (
            left_items,
            items,
            list,
            vis_games,
            cur_flat,
            list_paths,
            gl_len,
            flat_len,
            left_sel,
        )
    };

    // ---- 写回阶段 ----
    st.vis_games = vis_games;
    st.cur_flat = cur_flat;
    st.list_paths = list_paths.clone();
    let list_sel = if list.is_some() {
        if st.sel_file.is_some_and(|i| i >= list_paths.len()) {
            st.sel_file = None;
        }
        st.sel_file
    } else {
        st.sel_file = None;
        None
    };
    let total: usize = st.rows.iter().map(|r| r.files.len()).sum();
    let status = format!(
        "{}    |    共 {gl_len} 款游戏 / {total} 个修改器文件，当前显示 {flat_len} 项",
        st.root
    );

    FrameSnapshot {
        mode: if list.is_some() { ViewMode::List } else { ViewMode::Tiles },
        items,
        palette: st.palette.clone(),
        selected: None,
        toolbar: Some(ToolbarFrame {
            query: st.toolbar.query.clone(),
            date_idx: date_idx(st.toolbar.date),
            date_open: st.toolbar.date_open,
            focus_search: st.toolbar.focus_search,
            caret_on: st.toolbar.caret_on,
        }),
        left: Some(LeftFrame {
            header: format!("游戏列表 ({gl_len})"),
            items: left_items,
            selected: left_sel,
        }),
        rightbar: Some(RightBarFrame {
            tiles: list.is_none(),
            sort_idx: st.sort_idx,
            sort_open: st.sort_open,
        }),
        list: list.map(|rows_| ListFrame { rows: rows_, selected: list_sel }),
        status: Some(status),
        scroll: ScrollFrame { left: st.scroll_left, right: st.scroll_right },
        mouse: st.mouse,
        sb_drag: st.drag_sb.map(|(s, _)| s),
        ctx_menu: st
            .ctx_menu
            .map(|(x, y)| CtxMenuFrame { items: menu_items(), x, y }),
        modal: st.modal.as_ref().map(|m| ModalFrame {
            caption: m.caption.clone(),
            text: m.text.clone(),
            yes_no: m.yes_no,
            warn: m.warn,
        }),
        input: st.input.as_ref().map(|i| InputFrame {
            caption: i.caption.clone(),
            title: i.title.clone(),
            hint: i.hint.clone(),
            text: i.text.clone(),
            caret: i.caret,
            caret_on: st.caret_on,
        }),
        progress: st.progress.as_ref().map(|p| ProgressFrame {
            title: p.title.clone(),
            text: p.text.clone(),
            done: p.done,
            total: p.total,
        }),
    }
}