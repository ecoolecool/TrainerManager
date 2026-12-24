//! TrainerManager 主程序（便携版）。
//! 线程模型（契约 §4）：UI 线程跑 Win32 消息泵 + D2D 渲染，只读不可变快照；
//! 网络检查在独立工作线程（tokio runtime 随线程创建），结果经 crossbeam 通道
//! 由 WM_TIMER 轮询取回；core 层无 Win32，platform 层无网络依赖。

// GUI 程序：不分配控制台（双击 exe 不再弹命令行窗口）。
// 从终端运行时 stdout/stderr 仍继承父控制台，CLI 批处理模式（--recache 等）输出不受影响。
#![windows_subsystem = "windows"]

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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Local;
use clap::Parser;

use tm_core::config::{migrate, Store, Theme};
use tm_core::plugin_api::Fetcher;
use tm_core::portable::resolve_dir;
use tm_core::detect::{detect, parse_game_paths};
use tm_core::game_names::{builtin_cn_map, lookup_cn};
use tm_core::marks::{is_fresh, parse_marks};
use tm_core::model::{BadgeKind, FlingFile, FlingInfo, Platform, ScanSnapshot};
use tm_core::naming::{clean_game_name, fling_normalize, format_size, sanitize_file_name, sanitize_download_name};
use tm_core::portable::Portable;
use tm_core::view::{
    game_order_cmp, is_latest_of_game, sort_mode_from_idx, GameOrderInfo, SortMode,
};

use tm_platform::cover::decode;
use tm_platform::theme::Palette;
use tm_platform::win::detect::{epic_installed_names, steam_installed_appids, system_dark_mode};
use tm_platform::win::layout::{
    clamp_scroll, file_index_at, fling_layout, fling_row_at, game_index_at, game_list_top,
    input_layout, menu_layout, modal_layout, paths_layout, progress_layout, sb_drag, sb_geom,
    sb_jump, tile_index_at, tiles_geom, RightBarLayout, RightTarget, FILE_HEADER_H, FILE_ROW_H,
    FLING_ROW_H, GAME_ITEM_H, GAP, INPUT_FONT, LEFT_W, MARGIN, PATHS_LINE_H, RIGHTBAR_H, RIGHT_X,
    SB_W, STATUS_H,
};
use tm_platform::win::render::{
    CtxMenuFrame, FileRow, FlingFileRow, FlingFrame, FrameSnapshot, GameItem, InputFrame,
    LeftFrame, ListFrame, ModalFrame, PathsFrame, ProgressFrame, RightBarFrame, ScrollFrame,
    TileItem, ToolbarFrame, ViewMode,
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
    /// "以管理员运行"勾选（C# chkAdmin.Checked；运行/双击运行时生效，不持久化）。
    admin: bool,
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
    /// 最近一次事件的客户端尺寸（逻辑像素；键盘导航 ensure-visible 用，
    /// 默认 = 窗口初始客户区）。
    cli_w: f32,
    cli_h: f32,
    /// 右键菜单弹出位置（客户端逻辑坐标；C# lstGames ContextMenuStrip，overlay 实现）。
    ctx_menu: Option<(f32, f32)>,
    /// DarkMsg 模态框（None = 不显示；显示期间其余输入被吞，C# ShowDialog 语义）。
    modal: Option<ModalData>,
    /// 输入对话框（C# FetchCoverManual 2055；窗口内 overlay）。
    input: Option<InputData>,
    /// 进度对话框（C# ProgressForm 4643；窗口内 overlay）。
    progress: Option<ProgressData>,
    /// 插入符闪烁开关（poll 定时翻转；input / FLiNG 搜索框聚焦时驱动）。
    caret_on: bool,
    /// 下载进行中（C# WaitCursor 等价：期间忽略全部输入，偏差记入提交信息）。
    busy: bool,
    /// FLiNG 信息对话框（C# ShowFlingInfo；窗口内 overlay）。
    fling_dlg: Option<FlingData>,
    /// FLiNG 加载世代号（每次发起加载递增，过期结果丢弃）。
    fling_gen: u64,
    /// 工具栏按钮弹出菜单（C# ShowDirOptionsMenu 1825 / ShowUpdateOptionsMenu 1841 /
    /// ShowCoverOptionsMenu 1809；overlay 实现）。(种类, 按钮左缘 x)——弹出点 y 恒为 TOOLBAR_H。
    tb_menu: Option<(TbMenuKind, f32)>,
    /// 安装路径设置对话框（C# ConfigureGamePaths 2941；窗口内 overlay，多行编辑态）。
    paths_dlg: Option<PathsData>,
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
    /// 流程型模态的后续动作（None = 普通提示，关闭即完）。
    tag: Option<ModalTag>,
}

/// 带后续动作的模态标记（模态关闭/点"是"后由 on_input 续流程）。
#[derive(Clone)]
enum ModalTag {
    /// 新游戏下载确认（C# 3595 YesNo）：点"是"→ 建目录 + 进度框 + 后台下载。
    DlConfirm(PendingDl),
    /// 下载成功提示（C# 3648）：关闭后 need_cover 时续弹"检索封面"确认。
    DlDone { gname: String, need_cover: bool },
    /// 检索封面确认（C# 3663 YesNo）：点"是"→ 进度框 + 后台检索封面。
    CoverConfirm(String),
    /// 补缺失封面确认（C# FetchMissingCovers 1947 YesNo）：点"是"→ 进度框 + 批量抓取。
    /// 文案已在触发时拼好；此处只携带抓取清单（游戏名, 中文名）。
    MissingCoverConfirm(Vec<(String, Option<String>)>),
}

/// 待执行的 FLiNG 信息对话框下载（C# download 3554-3680 解析出的全部参数）。
#[derive(Clone)]
struct PendingDl {
    /// 附件标题（C# ffTitle，进度框与弹窗文案用）。
    title: String,
    /// 附件下载地址。
    url: String,
    /// 目标游戏名（新游戏时为推断名）。
    gname: String,
    /// 落盘目录（新游戏 = 修改器根目录/游戏名）。
    folder: PathBuf,
    /// 是否新建目录的游戏（成功后 New/Upd 角标与封面检索分支不同）。
    is_new: bool,
    /// referer（C# finalLink 首个链接）。
    referer: String,
    /// sanitize 后的文件名（进度框"正在下载：{safeName}"）。
    safe_name: String,
}

/// FLiNG 信息对话框状态（C# ShowFlingInfo 3456；窗口内 overlay 实现）。
struct FlingData {
    /// 打开时的游戏名（None = "添加新游戏"入口）。
    game: Option<String>,
    /// 搜索框内容。
    q: String,
    /// 插入符（字符下标）。
    caret: usize,
    /// 搜索框聚焦。
    q_focus: bool,
    /// lblTitle 状态行。
    title: String,
    /// 附件文件列表。
    files: Vec<FlingFile>,
    /// 选中行。
    sel: Option<usize>,
    /// 列表滚动量（逻辑像素）。
    scroll: f32,
    /// 当前帖子页链接（"打开官方页面"与下载 referer 用，C# finalLink）。
    final_link: String,
    /// 加载中（后台线程取回中；结果经 FlingLoaded 事件回主线程）。
    loading: bool,
    /// 加载世代号（丢弃过期结果；每次发起加载递增）。
    gen: u64,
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
    /// 取消信号（C# ProgressForm.Canceled）：关框/取消按钮置位，批量工作线程
    /// 每步检查后自行收尾（None = 该进度框不可取消，如单游戏手动封面）。
    cancel: Option<Arc<AtomicBool>>,
}

/// 工具栏按钮弹出菜单种类（C# v5.32/5.33 三处）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TbMenuKind {
    /// "目录选择"（C# ShowDirOptionsMenu 1825）。
    Dir,
    /// "游戏修改器更新"（C# ShowUpdateOptionsMenu 1841）。
    Update,
    /// "获取游戏封面"（C# ShowCoverOptionsMenu 1809）。
    Cover,
}

/// 工具栏弹出菜单项（三处均 2 项、无分隔条；文字与 C# 逐字一致）。
fn tb_menu_items(kind: TbMenuKind) -> Vec<(String, bool)> {
    match kind {
        TbMenuKind::Dir => vec![
            ("游戏安装目录".to_string(), false),
            ("修改器存放目录".to_string(), false),
        ],
        TbMenuKind::Update => vec![
            ("已安装游戏修改器".to_string(), false),
            ("全部游戏修改器".to_string(), false),
        ],
        TbMenuKind::Cover => vec![
            ("获取已有游戏封面".to_string(), false),
            ("获取所有游戏封面".to_string(), false),
        ],
    }
}

/// 安装路径设置对话框状态（C# ConfigureGamePaths 多行 TextBox 编辑态）。
struct PathsData {
    /// 每行一个游戏安装根目录（BOM 已剥）。
    lines: Vec<String>,
    /// 插入符所在行。
    caret_line: usize,
    /// 插入符所在列（字符下标）。
    caret_col: usize,
    /// 文本区滚动量（逻辑像素）。
    scroll: f32,
}

/// v0.9.17 在插入符处内联插入一段文本（粘贴，C# TextBox Ctrl+V 行为）：
/// \r\n 归一为 \n；多行拆多行（末行与插入符右侧原文合行）；插入符停在末尾。
fn paths_insert_text(d: &mut PathsData, text: &str) {
    let clean = text.replace("\r\n", "\n").replace('\r', "\n");
    let clean = clean.trim_end_matches('\n');
    if clean.is_empty() {
        return;
    }
    let added: Vec<String> = clean.split('\n').map(|l| l.trim().to_string()).collect();
    let chars: Vec<char> = d.lines[d.caret_line].chars().collect();
    let col = d.caret_col.min(chars.len());
    let head: String = chars[..col].iter().collect();
    let rest: String = chars[col..].iter().collect();
    let last = added[added.len() - 1].clone();
    let tail_line = if rest.is_empty() {
        last.clone()
    } else {
        format!("{last}{rest}")
    };
    let mut new_lines = vec![head];
    new_lines.extend(added[..added.len() - 1].iter().cloned());
    new_lines.push(tail_line);
    d.lines.splice(d.caret_line..d.caret_line + 1, new_lines);
    d.caret_line += added.len() - 1;
    d.caret_col = last.chars().count() + rest.chars().count();
}

/// v0.9.17 把一行文本作为独立新行插入（浏览选目录）：当前行在插入符处
/// 拆开，选中目录独占一行；文本框全空时直接填入该行。
fn paths_insert_line(d: &mut PathsData, line: &str) {
    if d.lines.len() == 1 && d.lines[0].trim().is_empty() {
        d.lines[0] = line.to_string();
        d.caret_line = 0;
        d.caret_col = line.chars().count();
        return;
    }
    let chars: Vec<char> = d.lines[d.caret_line].chars().collect();
    let col = d.caret_col.min(chars.len());
    let head: String = chars[..col].iter().collect();
    let rest: String = chars[col..].iter().collect();
    d.lines
        .splice(d.caret_line..d.caret_line + 1, [head, line.to_string(), rest]);
    d.caret_line += 1;
    d.caret_col = line.chars().count();
}

/// 右键菜单项（C# AttachGameMenu 1183-1272 完整顺序：9 项 + 1 分隔条）。
/// (文字, 是否分隔条)。下标即 C# 菜单语义编号（分隔条不可命中）。
fn menu_items() -> Vec<(String, bool)> {
    vec![
        ("添加新游戏（搜索 FLiNG）...".to_string(), false),
        (String::new(), true),
        ("获取 / 更新封面".to_string(), false),
        ("手动输入名称获取封面...".to_string(), false),
        ("下载最新版修改器".to_string(), false),
        ("查看 FLiNG 修改器信息...".to_string(), false),
        ("打开 FLiNG 修改器页面".to_string(), false),
        ("打开修改器文件夹".to_string(), false),
        ("打开游戏目录".to_string(), false),
    ]
}

/// C# 3269/1252 共用文案（FLiNG 缓存无链接）。
const NO_UPDATE_MSG: &str = "该游戏还没有检查过更新，请先点击“游戏修改器更新”。";

enum UiEvent {
    /// FLiNG 更新检查完成（结果已并入共享状态，这里只作重绘信号）。
    Fling,
    /// Steam appid 缓存刷新完成，行内平台可能已变化。
    Detected,
    /// 菜单"下载最新版修改器"完成（游戏名 + 自动检索到的 FlingInfo（若有）+
    /// 结果；成功后 poll 里刷新缓存+重扫）。
    Download(String, Option<FlingInfo>, Result<updates::DownloadedFile, String>),
    /// 菜单"获取 / 更新封面"完成（要写入 GameNames 的 (游戏, 中文名) 列表）。
    CoverBatch(Vec<(String, String)>),
    /// 菜单"手动输入名称获取封面"完成（游戏名 + 搜索词 + 是否成功）。
    ManualCover(String, String, bool),
    /// FLiNG 信息对话框：页面加载完成（世代号 + 结果；过期世代丢弃）。
    FlingLoaded(u64, updates::FlingPageResult),
    /// FLiNG 信息对话框：选定文件下载完成（参数 + 结果）。
    FlingDl(PendingDl, Result<updates::DownloadedFile, String>),
    /// FLiNG 信息对话框：下载成功后置的封面检索完成（游戏名 + 是否成功）。
    FlingCover(String, bool),
    /// 批量任务进度一步（已完成数, 游戏名, 成功数, okLabel "新版本"/"成功"）。
    /// C# ProgressForm.Report 4715 等价。
    BatchStep(usize, String, usize, &'static str),
    /// "游戏修改器更新"检查完成（Some = 未取消的结果表，并入缓存 + 完成弹窗；
    /// None = 已取消，仅收尾）。
    CheckDone(Option<BTreeMap<String, FlingInfo>>),
    /// v0.9.23 "游戏修改器更新"自动下载完成（检查数, 有更新数, 成功数, 失败数,
    /// 下载成功的游戏名列表）。C# 原版无此阶段——移植增强：检查发现更新后自动
    /// 下载最新修改器并显示进度（ProgressForm 同款，可取消）。
    AutoDlDone(usize, usize, usize, usize, Vec<String>),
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
        // C# DetectPlatforms 2748：展开各根目录的一级子目录名（PC 标记匹配用）
        snap.pc_dirs = tm_platform::win::detect::custom_root_dirs(&snap.custom_dirs);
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
        admin: false,
        vis_games: Vec::new(),
        cur_flat: Vec::new(),
        list_paths: Vec::new(),
        root: root_disp.clone(),
        root_path: trainer_dir.clone(),
        mouse: None,
        cli_w: 1084.0,
        cli_h: 721.0,
        ctx_menu: None,
        modal: None,
        input: None,
        progress: None,
        caret_on: false,
        busy: false,
        fling_dlg: None,
        fling_gen: 0,
        tb_menu: None,
        paths_dlg: None,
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
                UiEvent::Download(game, info, res) => {
                    // C# 3344-3350：成功 → has_update=false + SaveFlingCache + MarkRecent
                    // + Scan/ApplyFilter + "已下载"弹窗；失败 → 警告弹窗。
                    // v0.9.12：info 为无缓存时自动检索的结果 → 并入缓存（下载失败
                    // 也落盘，下次免再检索）。
                    st.busy = false;
                    let had_info = info.is_some();
                    if let Some(mut fi) = info {
                        if let Some(old) = st.fling.get(&game) {
                            fi.seen = fi.seen || old.seen;
                        }
                        st.fling.insert(game.clone(), fi);
                    }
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
                                tag: None,
                            });
                        }
                        Err(e) => {
                            // v0.9.12：检索到的页面信息照样落盘（下载失败不该
                            // 让下次点击重新检索）。
                            if had_info {
                                if let Some(dir) = &poll_dir {
                                    if writable {
                                        let _ = std::fs::write(
                                            dir.join("_fling_updates.txt"),
                                            updates::render_fling_cache(&st.fling),
                                        );
                                    }
                                }
                            }
                            st.modal = Some(ModalData {
                                caption: "下载修改器".to_string(),
                                text: e,
                                yes_no: false,
                                warn: true,
                                tag: None,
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
                            tag: None,
                        });
                    }
                    changed = true;
                }
                UiEvent::FlingLoaded(gen, res) => {
                    // C# load() BeginInvoke 段 3714-3752：写缓存 + 拼状态行 + 填列表。
                    // 世代不符 / 弹窗已关 / 已发起新加载 → 丢弃。
                    let stale = match &mut st.fling_dlg {
                        None => true,
                        Some(d) => d.gen != gen || !d.loading,
                    };
                    if !stale {
                        // 先算标题与缓存（借用 st.fling），最后统一写回 fling_dlg
                        let title = if !res.link.is_empty() {
                            // C# 3716-3725：命中帖子 → 以原始查询词为键写 flingInfo + 落盘
                            if let Some(mut info) = res.info.clone() {
                                if let Some(old) = st.fling.get(&res.q) {
                                    info.seen = info.seen || old.seen;
                                }
                                st.fling.insert(res.q.clone(), info);
                                if let Some(dir) = &poll_dir {
                                    if writable {
                                        let _ = std::fs::write(
                                            dir.join("_fling_updates.txt"),
                                            updates::render_fling_cache(&st.fling),
                                        );
                                    }
                                }
                            }
                            match &res.info {
                                Some(fi) => {
                                    let m = fi
                                        .modified
                                        .map(|m| m.format("%Y-%m-%d").to_string())
                                        .unwrap_or("未知".to_string());
                                    format!("{} · FLiNG 页面更新：{}", res.q, m)
                                }
                                None => {
                                    "FLiNG 页面（链接模式）· 已加载文件列表".to_string()
                                }
                            }
                        } else {
                            format!(
                                "没有在 FLiNG 上找到与“{}”匹配的页面，可点“打开官方页面”用搜索页查找。",
                                res.q
                            )
                        };
                        let d = st.fling_dlg.as_mut().unwrap();
                        // C# 3745：没解析到下载文件时状态行追加提示
                        let mut title = title;
                        if res.files.is_empty() && !title.is_empty() {
                            title.push_str(" · 页面上没有解析到下载文件");
                        }
                        d.loading = false;
                        d.title = title;
                        d.final_link = res.link;
                        d.files = res.files;
                        d.sel = None;
                        d.scroll = 0.0;
                    }
                    changed = true;
                }
                UiEvent::FlingDl(pend, res) => {
                    // C# download 3620-3672：成功 → 角标 + 缓存 + Scan + "已下载"弹窗；
                    // 新游戏且无封面 → 续弹"检索封面"确认。失败 → 警告弹窗。
                    st.busy = false;
                    st.progress = None;
                    match res {
                        Err(e) => {
                            st.modal = Some(ModalData {
                                caption: "下载修改器".to_string(),
                                text: format!("下载失败：{e}"),
                                yes_no: false,
                                warn: true,
                                tag: None,
                            });
                        }
                        Ok(d) => {
                            // C# 3627-3630：新游戏按目录反查列表实际游戏名
                            let mut mark_key = pend.gname.clone();
                            if pend.is_new {
                                for r in &st.rows {
                                    if r.folder.to_string_lossy().eq_ignore_ascii_case(&pend.folder.to_string_lossy()) {
                                        mark_key = r.game.clone();
                                        break;
                                    }
                                }
                            }
                            let kind = if pend.is_new { BadgeKind::New } else { BadgeKind::Upd };
                            st.marks
                                .insert(mark_key.clone(), (kind, Local::now().date_naive()));
                            if !pend.is_new {
                                if let Some(fi) = st.fling.get_mut(&pend.gname) {
                                    fi.has_update = false;
                                }
                            }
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
                            // C# 3659：新游戏且本地还没有封面文件 → 询问是否检索封面
                            let need_cover = pend.is_new
                                && poll_dir.as_ref().is_some_and(|dir| {
                                    !covers::cover_path(&covers::covers_dir(dir), &pend.gname).exists()
                                });
                            st.modal = Some(ModalData {
                                caption: "下载修改器".to_string(),
                                text: format!(
                                    "已下载：{}\n位置：{}",
                                    d.file_name,
                                    d.folder.to_string_lossy()
                                ),
                                yes_no: false,
                                warn: false,
                                tag: Some(ModalTag::DlDone { gname: pend.gname.clone(), need_cover }),
                            });
                        }
                    }
                    changed = true;
                }
                UiEvent::FlingCover(g, ok) => {
                    // C# 3668-3679：成功 → coverCache.Clear + ApplyFilter（重扫等价）+
                    // 提示；失败 → 警告。
                    st.busy = false;
                    st.progress = None;
                    if ok {
                        if let Some(dir) = &poll_dir {
                            rescan_dir = Some(dir.clone());
                        }
                        st.modal = Some(ModalData {
                            caption: "检索封面".to_string(),
                            text: format!("已获取“{g}”的封面与平台信息。"),
                            yes_no: false,
                            warn: false,
                            tag: None,
                        });
                    } else {
                        st.modal = Some(ModalData {
                            caption: "检索封面".to_string(),
                            text: "检索封面失败，可能是网络不通。可稍后右键该游戏选“获取/更新封面”重试。"
                                .to_string(),
                            yes_no: false,
                            warn: true,
                            tag: None,
                        });
                    }
                    changed = true;
                }
                UiEvent::BatchStep(done, game, ok, label) => {
                    // C# ProgressForm.Report 4715："{done} / {total}（{okLabel} {ok}）  {游戏>24截断}..."
                    if let Some(p) = st.progress.as_mut() {
                        let chars: Vec<char> = game.chars().collect();
                        let g: String = if chars.len() > 24 {
                            format!("{}...", chars[..24].iter().collect::<String>())
                        } else {
                            game.clone()
                        };
                        p.done = done;
                        p.text = format!("{done} / {}（{label} {ok}）  {g}", p.total);
                    }
                    changed = true;
                }
                UiEvent::CheckDone(map) => {
                    // C# 3139-3154：未取消 → 并入 flingInfo（seen 以旧值为准）+
                    // SaveFlingCache + "检查完成"信息框；取消 → 仅收尾。
                    st.busy = false;
                    st.progress = None;
                    if let Some(map) = map {
                        let n = map.len();
                        let cnt = map.values().filter(|i| i.has_update).count();
                        // v0.9.23：先记下本次检查有更新的游戏（map 随后被并入循环消耗）
                        let upd: Vec<String> = map
                            .iter()
                            .filter(|(_, i)| i.has_update)
                            .map(|(g, _)| g.clone())
                            .collect();
                        if n > 0 {
                            for (g, mut info) in map {
                                if let Some(old) = st.fling.get(&g) {
                                    info.seen = info.seen || old.seen;
                                }
                                st.fling.insert(g, info);
                            }
                            if writable {
                                if let Some(dir) = &poll_dir {
                                    let _ = std::fs::write(
                                        dir.join("_fling_updates.txt"),
                                        updates::render_fling_cache(&st.fling),
                                    );
                                }
                            }
                        }
                        // v0.9.23：有更新的游戏 → 自动下载最新修改器（进度框 + 可取消），
                        // "检查完成"文案并入 AutoDlDone 的完成弹窗，避免连续两框。
                        let plans: Vec<(String, String, PathBuf)> = if !upd.is_empty() {
                            upd.iter()
                                .filter_map(|g| {
                                    let link = st.fling.get(g)?.link.clone();
                                    let folder =
                                        st.rows.iter().find(|r| r.game == *g)?.folder.clone();
                                    if link.is_empty() || !folder.is_dir() {
                                        None
                                    } else {
                                        Some((g.clone(), link, folder))
                                    }
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                        if plans.is_empty() {
                            st.modal = Some(ModalData {
                                caption: "游戏修改器更新".to_string(),
                                text: format!("检查完成：{n} 款游戏，其中 {cnt} 款在 FLiNG 上有更新的版本。"),
                                yes_no: false,
                                warn: false,
                                tag: None,
                            });
                        } else {
                            let total = plans.len();
                            let cancel = Arc::new(AtomicBool::new(false));
                            st.busy = true;
                            st.progress = Some(ProgressData {
                                title: "正在自动下载更新...".to_string(),
                                text: String::new(),
                                done: 0,
                                total,
                                cancel: Some(Arc::clone(&cancel)),
                            });
                            let tx_ad = dl_tx.clone();
                            std::thread::spawn(move || {
                                let mut ok = 0usize;
                                let mut fail = 0usize;
                                let mut done = 0usize;
                                let mut games: Vec<String> = Vec::new();
                                match http::HttpFetcher::new() {
                                    Ok(f) => {
                                        for (game, link, folder) in plans {
                                            if cancel.load(Ordering::SeqCst) {
                                                break;
                                            }
                                            match updates::download_latest(&f, &link, &folder) {
                                                Ok(_) => {
                                                    ok += 1;
                                                    games.push(game.clone());
                                                }
                                                Err(_) => fail += 1,
                                            }
                                            done += 1;
                                            let _ = tx_ad.send(UiEvent::BatchStep(
                                                done,
                                                game,
                                                ok,
                                                "已下载",
                                            ));
                                            std::thread::sleep(std::time::Duration::from_millis(150));
                                        }
                                    }
                                    Err(_) => fail = total,
                                }
                                let _ = tx_ad.send(UiEvent::AutoDlDone(n, cnt, ok, fail, games));
                            });
                        }
                    }
                    changed = true;
                }
                UiEvent::AutoDlDone(n, cnt, ok, fail, games) => {
                    // v0.9.23 自动下载收尾：已下载游戏清红胶囊（等价单次下载
                    // Download 3344-3350 的 has_update=false + 绿"新"标记）+ 落盘
                    // 缓存 + 重扫把新文件收进列表。
                    st.busy = false;
                    st.progress = None;
                    let today = Local::now().date_naive();
                    for g in &games {
                        if let Some(fi) = st.fling.get_mut(g) {
                            fi.has_update = false;
                        }
                        st.marks.insert(g.clone(), (BadgeKind::Upd, today));
                    }
                    if let Some(dir) = &poll_dir {
                        if writable && !games.is_empty() {
                            let _ = std::fs::write(
                                dir.join("_fling_updates.txt"),
                                updates::render_fling_cache(&st.fling),
                            );
                            let _ = std::fs::write(
                                dir.join("_recent_marks.txt"),
                                tm_core::marks::render_marks(&st.marks),
                            );
                        }
                        if !games.is_empty() {
                            rescan_dir = Some(dir.clone());
                        }
                    }
                    st.modal = Some(ModalData {
                        caption: "游戏修改器更新".to_string(),
                        text: format!(
                            "检查完成：{n} 款游戏，其中 {cnt} 款在 FLiNG 上有更新的版本。\n自动下载：成功 {ok} 款，失败 {fail} 款。"
                        ),
                        yes_no: false,
                        warn: fail > 0,
                        tag: None,
                    });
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
        // 输入对话框 / FLiNG 搜索框 / 安装路径对话框聚焦时驱动插入符闪烁
        let caret_needed = st.input.is_some()
            || st.fling_dlg.as_ref().is_some_and(|d| d.q_focus)
            || st.paths_dlg.is_some();
        if caret_needed {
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
        // FLiNG 信息对话框流程（解锁后 spawn 工作线程）
        let mut do_fling_load: Option<(u64, String)> = None;
        let mut do_fling_dl_start: Option<PendingDl> = None;
        let mut do_fling_cover: Option<String> = None;
        // v0.7.0 工具栏三菜单流程（解锁后执行；语义见对应 C# 函数）
        let mut do_open_paths = false;
        // v0.9.17 安装路径对话框"浏览..."（模态目录选择，事件处理后执行）
        let mut do_browse = false;
        let mut do_check_updates: Option<bool> = None;
        let mut do_fetch_missing: Option<bool> = None;
        let mut do_missing_start: Option<Vec<(String, Option<String>)>> = None;
        let mut do_paths_saved = false;
        {
            let mut st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(m) = st.modal.clone() {
                // DarkMsg 模态（C# ShowDialog：吞掉其余全部输入；✕/按钮/Enter/Esc 可关）。
                // 偏差：不支持标题栏拖拽（C# DarkWin.AddTitleBar 有拖拽）。
                match ev {
                    InputEvent::Click { x, y, client_w, client_h } => {
                        let lay = modal_layout(&m.text, m.yes_no, client_w, client_h);
                        // 区分按了哪个按钮（流程型模态点"是"才续动作；btns[0]=是/确定）
                        let mut pressed = None;
                        for (bi, b) in lay.btns.iter().enumerate() {
                            if b.contains(x, y) {
                                pressed = Some(bi);
                            }
                        }
                        if lay.close.contains(x, y) || pressed.is_some() {
                            let tag = m.tag.clone();
                            st.modal = None;
                            match (&tag, pressed) {
                                (Some(ModalTag::DlConfirm(p)), Some(0)) => {
                                    do_fling_dl_start = Some(p.clone());
                                }
                                (Some(ModalTag::DlDone { gname, need_cover: true }), _) => {
                                    // C# 3659-3666：下载成功弹窗关闭后续弹"检索封面"确认
                                    st.modal = Some(cover_confirm_modal(gname));
                                }
                                (Some(ModalTag::CoverConfirm(g)), Some(0)) => {
                                    do_fling_cover = Some(g.clone());
                                }
                                (Some(ModalTag::MissingCoverConfirm(pairs)), Some(0)) => {
                                    // C# FetchMissingCovers 1956-1958：点"是" → FetchCovers(todo, false)
                                    do_missing_start = Some(pairs.clone());
                                }
                                _ => {}
                            }
                            st.dirty = true;
                        }
                    }
                    InputEvent::Key(vk) if vk == 0x1B || vk == 0x0D => {
                        // Esc = CancelButton、Enter = AcceptButton（C# 4494-4503）
                        // 偏差：Enter 不区分主/次按钮，一律只关框不续流程。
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
                                                    cancel: None,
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
                                0x56 => {
                                    // Ctrl+V 粘贴（v0.9.24 与路径对话框同款；单行
                                    // 输入剥掉换行符，Ctrl 按住时 WM_CHAR 发的是被
                                    // 平台层过滤的 0x16，不会重复插入）
                                    if tm_platform::win::window::ctrl_held() {
                                        if let Some(t) = tm_platform::win::clipboard::get_text() {
                                            // v0.9.26 尾部空白清理（复制源常带尾随空格）
                                            let t: String = t
                                                .chars()
                                                .filter(|c| !matches!(c, '\r' | '\n'))
                                                .collect();
                                            let t = t.trim_end().to_string();
                                            if !t.is_empty() {
                                                if inp.sel_all {
                                                    inp.text.clear();
                                                    inp.caret = 0;
                                                    inp.sel_all = false;
                                                }
                                                let col = inp.caret.min(len);
                                                let n = t.chars().count();
                                                let mut chars: Vec<char> = inp.text.chars().collect();
                                                for (i, c) in t.chars().enumerate() {
                                                    chars.insert(col + i, c);
                                                }
                                                inp.text = chars.into_iter().collect();
                                                inp.caret = col + n;
                                            }
                                        }
                                    }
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
                                            cancel: None,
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
            } else if st.paths_dlg.is_some() {
                // 安装路径设置（C# ConfigureGamePaths ShowDialog：吞掉其余全部输入）。
                // 偏差（记入提交信息）：
                // 多行 TextBox 中 Enter = 换行（WinForms AcceptButton 不触发）。
                match ev {
                    InputEvent::Key(vk) => {
                        if vk == 0x1B {
                            // Esc = CancelButton
                            st.paths_dlg = None;
                        } else if let Some(d) = st.paths_dlg.as_mut() {
                            let len = |d: &PathsData| d.lines[d.caret_line].chars().count();
                            match vk {
                                0x0D => {
                                    // Enter：在插入符处换行
                                    let chars: Vec<char> = d.lines[d.caret_line].chars().collect();
                                    let col = d.caret_col.min(chars.len());
                                    let head: String = chars[..col].iter().collect();
                                    let rest: String = chars[col..].iter().collect();
                                    d.lines[d.caret_line] = head;
                                    d.lines.insert(d.caret_line + 1, rest);
                                    d.caret_line += 1;
                                    d.caret_col = 0;
                                }
                                0x08 => {
                                    // Backspace：删前一个字符；行首则并回上一行
                                    if d.caret_col > 0 {
                                        let mut chars: Vec<char> =
                                            d.lines[d.caret_line].chars().collect();
                                        chars.remove(d.caret_col - 1);
                                        d.lines[d.caret_line] = chars.into_iter().collect();
                                        d.caret_col -= 1;
                                    } else if d.caret_line > 0 {
                                        let prev_len = d.lines[d.caret_line - 1].chars().count();
                                        let cur = std::mem::take(&mut d.lines[d.caret_line]);
                                        d.lines[d.caret_line - 1].push_str(&cur);
                                        d.lines.remove(d.caret_line);
                                        d.caret_line -= 1;
                                        d.caret_col = prev_len;
                                    }
                                }
                                0x2E => {
                                    // Delete：删插入符处字符；行尾则并下一行
                                    let l = len(d);
                                    if d.caret_col < l {
                                        let mut chars: Vec<char> =
                                            d.lines[d.caret_line].chars().collect();
                                        chars.remove(d.caret_col);
                                        d.lines[d.caret_line] = chars.into_iter().collect();
                                    } else if d.caret_line + 1 < d.lines.len() {
                                        let next = std::mem::take(&mut d.lines[d.caret_line + 1]);
                                        d.lines[d.caret_line].push_str(&next);
                                        d.lines.remove(d.caret_line + 1);
                                    }
                                }
                                0x25 => {
                                    // ←
                                    d.caret_col = d.caret_col.saturating_sub(1);
                                }
                                0x27 => {
                                    // →
                                    let l = len(d);
                                    d.caret_col = (d.caret_col + 1).min(l);
                                }
                                0x26 => {
                                    // ↑
                                    if d.caret_line > 0 {
                                        d.caret_line -= 1;
                                        let l = len(d);
                                        d.caret_col = d.caret_col.min(l);
                                    }
                                }
                                0x28 => {
                                    // ↓
                                    if d.caret_line + 1 < d.lines.len() {
                                        d.caret_line += 1;
                                        let l = len(d);
                                        d.caret_col = d.caret_col.min(l);
                                    }
                                }
                                0x24 => {
                                    // Home
                                    d.caret_col = 0;
                                }
                                0x23 => {
                                    // End
                                    let l = len(d);
                                    d.caret_col = l;
                                }
                                0x56 => {
                                    // Ctrl+V 粘贴（v0.9.17；Ctrl 按住时 WM_CHAR
                                    // 发的是被平台层过滤的 0x16 控制符，不会重复插入）
                                    if tm_platform::win::window::ctrl_held() {
                                        if let Some(t) = tm_platform::win::clipboard::get_text() {
                                            paths_insert_text(d, &t);
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        st.dirty = true;
                    }
                    InputEvent::Char(c) => {
                        if let Some(d) = st.paths_dlg.as_mut() {
                            let chars: Vec<char> = d.lines[d.caret_line].chars().collect();
                            let col = d.caret_col.min(chars.len());
                            let mut s: String = chars[..col].iter().collect();
                            s.push(c);
                            s.extend(chars[col..].iter());
                            d.lines[d.caret_line] = s;
                            d.caret_col = col + 1;
                            st.dirty = true;
                        }
                    }
                    InputEvent::Click { x, y, client_w, client_h } => {
                        let lay = paths_layout(client_w, client_h);
                        if lay.close.contains(x, y) || lay.btn_cancel.contains(x, y) {
                            st.paths_dlg = None;
                        } else if lay.btn_browse.contains(x, y) {
                            // v0.9.17 浏览目录：SHBrowseForFolderW 是模态阻塞调用，
                            // 不能在输入回调里跑 → 置标志，事件处理后（锁外）执行
                            do_browse = true;
                        } else if lay.txt.contains(x, y) {
                            // 点击定位插入符（C# TextBox 点击行为，v0.9.15 补齐）
                            if let Some(d) = st.paths_dlg.as_mut() {
                                let n_lines = d.lines.len().max(1);
                                let idx = ((y - lay.txt.y - 2.0 + d.scroll) / PATHS_LINE_H)
                                    .floor() as usize;
                                d.caret_line = idx.min(n_lines - 1);
                                let chars: Vec<char> = d.lines[d.caret_line].chars().collect();
                                let tx = x - lay.txt.x - 4.0;
                                let mut col = 0;
                                while col < chars.len() {
                                    let probe: String = chars[..col + 1].iter().collect();
                                    if tm_platform::win::layout::est_text_w(&probe, INPUT_FONT)
                                        > tx
                                    {
                                        break;
                                    }
                                    col += 1;
                                }
                                d.caret_col = col;
                                st.caret_on = true;
                                st.dirty = true;
                            }
                        } else if lay.btn_ok.contains(x, y) {
                            if let Some(d) = st.paths_dlg.take() {
                                // C# 3019：WriteAllText + UTF8Encoding(true)（带 BOM）
                                let text = d.lines.join("\n");
                                let ok = std::fs::write(
                                    portable_in.root.join("GamePaths.txt"),
                                    format!("\u{FEFF}{text}"),
                                )
                                .is_ok();
                                if ok {
                                    // 重新解析登记目录（与启动读取同路径），
                                    // 保存成功后 StartPlatformScan 在锁外触发。
                                    st.snap.custom_dirs = parse_game_paths(&text, |p| p.is_dir())
                                        .into_iter()
                                        .map(PathBuf::from)
                                        .collect();
                                    st.snap.pc_dirs = tm_platform::win::detect::custom_root_dirs(
                                        &st.snap.custom_dirs,
                                    );
                                    do_paths_saved = true;
                                } else {
                                    st.modal = Some(ModalData {
                                        caption: "安装路径设置".to_string(),
                                        text: "保存失败：无法写入 GamePaths.txt（目录只读或被占用）。"
                                            .to_string(),
                                        yes_no: false,
                                        warn: true,
                                        tag: None,
                                    });
                                }
                            }
                        }
                        // 其他位置点击：吞掉（C# ShowDialog）
                    }
                    InputEvent::Scroll { x, y, dy, client_w, client_h } => {
                        let lay = paths_layout(client_w, client_h);
                        if lay.txt.contains(x, y) {
                            if let Some(d) = st.paths_dlg.as_mut() {
                                let content_h =
                                    d.lines.len().saturating_sub(1) as f32 * PATHS_LINE_H;
                                d.scroll = clamp_scroll(d.scroll + dy, content_h, lay.txt.h);
                            }
                            st.dirty = true;
                        }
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
                            // C# ProgressForm.Canceled：批量工作线程据此提前收尾
                            if let Some(c) =
                                st.progress.as_ref().and_then(|p| p.cancel.as_ref())
                            {
                                c.store(true, Ordering::SeqCst);
                            }
                            st.progress = None;
                            st.busy = false;
                            st.dirty = true;
                        }
                    }
                    InputEvent::Key(vk) if vk == 0x1B => {
                        if let Some(c) = st.progress.as_ref().and_then(|p| p.cancel.as_ref()) {
                            c.store(true, Ordering::SeqCst);
                        }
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
            } else if st.fling_dlg.is_some() {
                // FLiNG 信息对话框（C# ShowFlingInfo 是独立模态窗，这里为窗口内 overlay）。
                // 偏差（记提交信息）：Esc 可关弹窗（C# 无 CancelButton）；
                // 点搜索框插入符移到末尾而非点击处；Enter 在聚焦时=搜索、未聚焦时=下载选中行。
                match ev {
                    InputEvent::Click { x, y, client_w, client_h } => {
                        let lay = fling_layout(client_w, client_h);
                        if lay.close.contains(x, y) {
                            st.fling_dlg = None;
                            st.dirty = true;
                        } else if lay.qbox.contains(x, y) {
                            if let Some(d) = st.fling_dlg.as_mut() {
                                d.q_focus = true;
                                d.caret = d.q.chars().count();
                            }
                            st.dirty = true;
                        } else if lay.btn_q.contains(x, y) {
                            do_fling_load = fling_start_load(&mut st);
                            st.dirty = true;
                        } else if lay.btn_open.contains(x, y) {
                            // C# 3755-3765：finalLink 空 → 搜索页；q 空 → FLiNG 首页
                            let link = st.fling_dlg.as_ref().map(|d| {
                                if !d.final_link.is_empty() {
                                    d.final_link.clone()
                                } else if !d.q.trim().is_empty() {
                                    format!(
                                        "https://flingtrainer.com/?s={}",
                                        updates::percent_encode(d.q.trim())
                                    )
                                } else {
                                    "https://flingtrainer.com".to_string()
                                }
                            });
                            if let Some(l) = link {
                                if let Err(e) = tm_platform::win::shell::open_url(&l) {
                                    eprintln!("打开 FLiNG 页面失败: {e}");
                                }
                            }
                        } else {
                            // C# 3766-3772：lvT 单击（Click 事件）即下载选中行
                            let row = st
                                .fling_dlg
                                .as_ref()
                                .and_then(|d| fling_row_at(&lay, y, d.scroll, d.files.len()));
                            if let Some(i) = row {
                                st.fling_dlg.as_mut().unwrap().sel = Some(i);
                                st.fling_dlg.as_mut().unwrap().q_focus = false;
                                do_fling_dl_start = fling_resolve_row(&mut st, f5_dir.as_deref(), i);
                                st.dirty = true;
                            }
                        }
                    }
                    InputEvent::Key(vk) => {
                        let q_focus =
                            st.fling_dlg.as_ref().is_some_and(|d| d.q_focus);
                        match vk {
                            0x1B => {
                                // 偏差：C# 无 CancelButton；这里 Esc 关弹窗
                                st.fling_dlg = None;
                                st.dirty = true;
                            }
                            0x0D => {
                                // C# 3773-3778：txtQ Enter = 搜索；lvT Enter = 下载选中行
                                if q_focus {
                                    do_fling_load = fling_start_load(&mut st);
                                } else if let Some(i) =
                                    st.fling_dlg.as_ref().and_then(|d| d.sel)
                                {
                                    do_fling_dl_start =
                                        fling_resolve_row(&mut st, f5_dir.as_deref(), i);
                                }
                                st.dirty = true;
                            }
                            0x08 | 0x2E | 0x25 | 0x27 | 0x24 | 0x23 if q_focus => {
                                // 编辑键与 input 对话框同规则
                                if let Some(d) = st.fling_dlg.as_mut() {
                                    let len = d.q.chars().count();
                                    match vk {
                                        0x08 => {
                                            if d.caret > 0 {
                                                let mut cs: Vec<char> = d.q.chars().collect();
                                                cs.remove(d.caret - 1);
                                                d.q = cs.into_iter().collect();
                                                d.caret -= 1;
                                            }
                                        }
                                        0x2E => {
                                            let mut cs: Vec<char> = d.q.chars().collect();
                                            if d.caret < cs.len() {
                                                cs.remove(d.caret);
                                                d.q = cs.into_iter().collect();
                                            }
                                        }
                                        0x25 => d.caret = d.caret.saturating_sub(1),
                                        0x27 => d.caret = (d.caret + 1).min(len),
                                        0x24 => d.caret = 0,
                                        _ => d.caret = len, // 0x23 End
                                    }
                                }
                                st.dirty = true;
                            }
                            0x56 => {
                                // Ctrl+V 粘贴搜索框（v0.9.24；单行剥换行符）
                                if q_focus && tm_platform::win::window::ctrl_held() {
                                    if let Some(t) = tm_platform::win::clipboard::get_text() {
                                        // v0.9.26 尾部空白清理（复制源常带尾随空格）
                                        let t: String = t
                                            .chars()
                                            .filter(|c| !matches!(c, '\r' | '\n'))
                                            .collect();
                                        let t = t.trim_end().to_string();
                                        if !t.is_empty() {
                                            if let Some(d) = st.fling_dlg.as_mut() {
                                                let mut cs: Vec<char> = d.q.chars().collect();
                                                let col = d.caret.min(cs.len());
                                                let n = t.chars().count();
                                                for (i, c) in t.chars().enumerate() {
                                                    cs.insert(col + i, c);
                                                }
                                                d.q = cs.into_iter().collect();
                                                d.caret = col + n;
                                            }
                                            st.dirty = true;
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    InputEvent::Char(c) => {
                        if st.fling_dlg.as_ref().is_some_and(|d| d.q_focus) {
                            if let Some(d) = st.fling_dlg.as_mut() {
                                let mut cs: Vec<char> = d.q.chars().collect();
                                cs.insert(d.caret.min(cs.len()), c);
                                d.q = cs.into_iter().collect();
                                d.caret += 1;
                            }
                            st.dirty = true;
                        }
                    }
                    InputEvent::Scroll { x, y, dy, client_w, client_h } => {
                        let lay = fling_layout(client_w, client_h);
                        if lay.list_body.contains(x, y) {
                            if let Some(d) = st.fling_dlg.as_mut() {
                                let content_h = d.files.len() as f32 * FLING_ROW_H;
                                d.scroll = clamp_scroll(d.scroll + dy, content_h, lay.list_body.h);
                            }
                            st.dirty = true;
                        }
                    }
                    InputEvent::Move { x, y, .. } => {
                        if st.mouse != Some((x, y)) {
                            st.mouse = Some((x, y));
                            st.dirty = true;
                        }
                    }
                    _ => {}
                }
            } else {
            match ev {
                InputEvent::Key(vk) => {
                    if vk == 0x74 {
                        // VK_F5
                        do_refresh = true;
                    } else if st.toolbar.on_key(vk) {
                        st.dirty = true;
                    } else if vk == 0x56 && st.toolbar.focus_search {
                        // Ctrl+V 粘贴进左上角搜索框（v0.9.25；Ctrl 按住时
                        // WM_CHAR 发的是被平台层过滤的 0x16，不会重复插入）
                        if tm_platform::win::window::ctrl_held() {
                            if let Some(t) = tm_platform::win::clipboard::get_text() {
                                if st.toolbar.paste(&t) {
                                    st.dirty = true;
                                }
                            }
                        }
                    } else if vk == 0x0D {
                        // Enter = C# RunSelected
                        run_selected(&mut st);
                    } else if matches!(vk, 0x26 | 0x28 | 0x20 | 0x21 | 0x23 | 0x24) {
                        // 左游戏列表键盘导航（C# ListBox 原生方向键 + EnsureGameSelected 947）。
                        // 键位：↑0x26 ↓0x28 PgUp0x21 PgDn0x20 Home0x24 End0x23。
                        let count = st.vis_games.len() + 1;
                        let cur = match &st.sel_game {
                            None => 0usize,
                            Some(g) => st.vis_games.iter().position(|n| n == g).map_or(0, |i| i + 1),
                        };
                        let view_h = st.cli_h - game_list_top() - STATUS_H;
                        let page = ((view_h / GAME_ITEM_H).floor()).max(1.0) as usize;
                        let target = match vk {
                            0x26 => cur.saturating_sub(1),
                            0x28 => (cur + 1).min(count - 1),
                            0x21 => cur.saturating_sub(page),
                            0x20 => (cur + page).min(count - 1),
                            0x24 => 0,
                            _ => count - 1, // 0x23 End
                        };
                        if target != cur {
                            st.sel_game = if target == 0 {
                                None
                            } else {
                                Some(st.vis_games[target - 1].clone())
                            };
                            st.sel_file = None;
                            st.scroll_right = 0.0;
                            // EnsureGameSelected：选中行保持可视（页顶对齐 C# 953-954）
                            let top = (st.scroll_left / GAME_ITEM_H).floor() as i64;
                            if (target as i64) < top {
                                st.scroll_left = target as f32 * GAME_ITEM_H;
                            } else if target as i64 >= top + page as i64 {
                                st.scroll_left = (target as i64 + 1 - page as i64) as f32 * GAME_ITEM_H;
                            }
                            let content_h = count as f32 * GAME_ITEM_H;
                            st.scroll_left = clamp_scroll(st.scroll_left, content_h, view_h);
                            st.dirty = true;
                        }
                    } else if vk == 0x1B {
                        // Esc：先收右键菜单/工具栏弹层，再收排序弹层
                        if st.ctx_menu.take().is_some()
                            || st.tb_menu.take().is_some()
                            || st.sort_open
                        {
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
                    st.tb_menu = None;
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
                                // 0 添加新游戏（C# 1185-1188 → ShowFlingInfo(null)：
                                // 空 q 不自动加载，仅打开对话框显示提示文案）
                                0 => {
                                    do_fling_load = fling_open(&mut st, None);
                                }
                                // 2 获取 / 更新封面（C# miCover 1189 → FetchCovers([g], true)）
                                2 => {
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
                                                cancel: None,
                                            });
                                            do_fetch_cover = Some((g, cn));
                                        }
                                        // C# rootPath 恒存在；Rust 未设置目录时不动作（偏差记提交信息）
                                    }
                                }
                                // 3 手动输入名称获取封面...（C# miCoverManual → FetchCoverManual 2055）
                                3 => {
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
                                // 4 下载最新版修改器（C# DownloadLatest 3264）
                                // v0.9.12 改进：无缓存链接时不再弹"请先检查更新"，
                                // 而是由工作线程自动检索 FLiNG（等价于"游戏修改器
                                // 更新"里的单游戏检查）后再下载。
                                4 => {
                                    if let Some(g) = st.sel_game.clone() {
                                        let link = st
                                            .fling
                                            .get(&g)
                                            .map(|f| f.link.clone())
                                            .unwrap_or_default();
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
                                                    tag: None,
                                                });
                                            }
                                        }
                                    }
                                }
                                // 5 查看 FLiNG 修改器信息...（C# miFlingInfo 1229-1238 →
                                // ShowFlingInfo(g)：预填游戏名并立即加载；"全部游戏"不弹）
                                5 => {
                                    if let Some(g) = st.sel_game.clone() {
                                        if !g.starts_with("全部游戏") {
                                            do_fling_load = fling_open(&mut st, Some(g));
                                        }
                                    }
                                }
                                // 6 打开 FLiNG 修改器页面（C# 1240-1254：无缓存链接 → 信息弹窗）
                                6 => {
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
                                                tag: None,
                                            });
                                        } else if let Err(e) =
                                            tm_platform::win::shell::open_url(&link)
                                        {
                                            eprintln!("打开 FLiNG 页面失败: {e}");
                                        }
                                    }
                                }
                                // 7 打开修改器文件夹（C# 1195-1208：explorer /select 首个文件）
                                7 => {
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
                                // 8 打开游戏目录（C# 1257-1277：FindGameDir → explorer；找不到 → 信息弹窗）
                                8 => {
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
                                                    tag: None,
                                                });
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    } else if let Some((kind, anchor_x)) = st.tb_menu {
                        // 工具栏弹层已开：任意点击先收菜单（C# ContextMenuStrip），
                        // 命中菜单项才执行对应动作。
                        st.tb_menu = None;
                        st.dirty = true;
                        let lay = menu_layout(&tb_menu_items(kind), client_w, client_h, anchor_x, TOOLBAR_H);
                        if let Some(i) = lay.hit(x, y) {
                            match (kind, i) {
                                (TbMenuKind::Dir, 0) => do_open_paths = true,
                                (TbMenuKind::Dir, 1) => do_pick_dir = true,
                                (TbMenuKind::Update, 0) => do_check_updates = Some(true),
                                (TbMenuKind::Update, 1) => do_check_updates = Some(false),
                                (TbMenuKind::Cover, 0) => do_fetch_missing = Some(true),
                                (TbMenuKind::Cover, 1) => do_fetch_missing = Some(false),
                                _ => {}
                            }
                        }
                    } else if y < TOOLBAR_H {
                        let lay = ToolbarLayout::compute(client_w);
                        match lay.hit(x, y, st.toolbar.date_open) {
                            Some(t) => match st.toolbar.click(t) {
                                ToolbarAction::Refresh => do_refresh = true,
                                // 三处下拉菜单（C# ShowDirOptionsMenu 等）：记按钮左缘 x 作弹层锚点
                                ToolbarAction::DirMenu => {
                                    st.tb_menu =
                                        Some((TbMenuKind::Dir, lay.dir_select.map(|r| r.x).unwrap_or(580.0)));
                                    st.dirty = true;
                                }
                                ToolbarAction::UpdateMenu => {
                                    st.tb_menu = Some((
                                        TbMenuKind::Update,
                                        lay.update.map(|r| r.x).unwrap_or(660.0),
                                    ));
                                    st.dirty = true;
                                }
                                ToolbarAction::CoverMenu => {
                                    st.tb_menu = Some((
                                        TbMenuKind::Cover,
                                        lay.cover.map(|r| r.x).unwrap_or(776.0),
                                    ));
                                    st.dirty = true;
                                }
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
                                Some(RightTarget::AdminCheck) => {
                                    // C# chkAdmin.CheckedChanged：仅切换勾选，无其他副作用。
                                    st.admin = !st.admin;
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
                        // 列表行双击 → 运行（C# lvFiles.DoubleClick → RunSelected，4085：
                        // 遵循"以管理员运行"勾选）。选中行即命中行，故直接 RunSelected。
                        run_selected(&mut st);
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
                InputEvent::Move { x, y, client_w, client_h } => {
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
                    st.cli_w = client_w;
                    st.cli_h = client_h;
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
            // v0.9.12：link 为空 → 先自动检索该游戏的 FLiNG 页面（等价于
            // "游戏修改器更新"里的单游戏检查），命中后下载；检索结果随事件
            // 送回，主线程并入缓存。
            let tx_dl = menu_tx.clone();
            std::thread::spawn(move || {
                let mut info: Option<FlingInfo> = None;
                let res = match http::HttpFetcher::new() {
                    Ok(f) => {
                        let mut link = link;
                        if link.is_empty() {
                            match f.get_text(&updates::search_url(&game)) {
                                Err(e) => Err(format!(
                                    "下载出错：{e}\n可以右键“打开 FLiNG 修改器页面”手动下载。"
                                )),
                                Ok(json) => match tm_core::fling::parse_fling_posts(&json, &game)
                                {
                                    Some(fi) => {
                                        if fi.link.is_empty() {
                                            Err(format!(
                                                "FLiNG 上没有找到“{game}”的修改器下载链接。\n可右键“查看 FLiNG 修改器信息”手动挑选。"
                                            ))
                                        } else {
                                            info = Some(fi.clone());
                                            link = fi.link;
                                            updates::download_latest(&f, &link, &folder)
                                        }
                                    }
                                    None => Err(format!(
                                        "FLiNG 上没有找到“{game}”的修改器页面。\n可右键“查看 FLiNG 修改器信息”手动搜索。"
                                    )),
                                },
                            }
                        } else {
                            updates::download_latest(&f, &link, &folder)
                        }
                    }
                    Err(e) => Err(format!(
                        "下载出错：{e}\n可以右键“打开 FLiNG 修改器页面”手动下载。"
                    )),
                };
                let _ = tx_dl.send(UiEvent::Download(game, info, res));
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
        if let Some((gen, q)) = do_fling_load {
            // C# ShowFlingInfo load()：后台线程抓页面，结果经 FlingLoaded 回主线程。
            let tx_l = menu_tx.clone();
            std::thread::spawn(move || {
                let res = match http::HttpFetcher::new() {
                    Ok(f) => updates::load_fling_page(&f, &q),
                    Err(e) => {
                        eprintln!("FLiNG 加载失败: {e}");
                        updates::FlingPageResult { q, info: None, link: String::new(), files: Vec::new() }
                    }
                };
                let _ = tx_l.send(UiEvent::FlingLoaded(gen, res));
            });
        }
        if let Some(pend) = do_fling_dl_start {
            // C# download 3585-3620：新游戏先建目录（失败 → 警告并中止），
            // 然后 ProgressForm + 工作线程下载。
            let mut ok = true;
            if pend.is_new {
                match f5_dir.clone() {
                    Some(root) => {
                        let dir = root.join(&pend.gname);
                        if let Err(e) = std::fs::create_dir_all(&dir) {
                            let mut st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
                            st.modal = Some(ModalData {
                                caption: "下载修改器".to_string(),
                                text: format!("新建目录失败：{e}"),
                                yes_no: false,
                                warn: true,
                                tag: None,
                            });
                            st.dirty = true;
                            ok = false;
                        }
                    }
                    None => {
                        let mut st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
                        st.modal = Some(ModalData {
                            caption: "下载修改器".to_string(),
                            text: "修改器目录未设置。".to_string(),
                            yes_no: false,
                            warn: true,
                            tag: None,
                        });
                        st.dirty = true;
                        ok = false;
                    }
                }
            }
            if ok {
                {
                    let mut st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
                    st.busy = true;
                    st.progress = Some(ProgressData {
                        title: format!("正在下载：{}", pend.safe_name),
                        text: String::new(),
                        done: 0,
                        total: 1,
                        cancel: None,
                    });
                    st.dirty = true;
                }
                let tx_d = menu_tx.clone();
                std::thread::spawn(move || {
                    let referer = if pend.referer.is_empty() {
                        None
                    } else {
                        Some(pend.referer.as_str())
                    };
                    let res = match http::HttpFetcher::new() {
                        Ok(f) => {
                            updates::download_file(&f, &pend.url, referer, &pend.folder, &pend.title)
                        }
                        Err(e) => Err(format!("下载出错：{e}")),
                    };
                    let _ = tx_d.send(UiEvent::FlingDl(pend, res));
                });
            }
        }
        if let Some(g) = do_fling_cover {
            // C# 3668：ProgressForm + 后台线程 TryFetchSteamCover(g, g)。
            let tx_fc = menu_tx.clone();
            let dir = f5_dir.clone().unwrap_or_default();
            std::thread::spawn(move || {
                let ok = match http::HttpFetcher::new() {
                    Ok(f) => {
                        let cdir = covers::covers_dir(&dir);
                        let mut ids = covers::load_cover_ids(&covers::cover_ids_path(&cdir));
                        covers::try_fetch_steam_cover(&f, &cdir, &g, &g, &mut ids).is_some()
                    }
                    Err(_) => false,
                };
                let _ = tx_fc.send(UiEvent::FlingCover(g, ok));
            });
        }
        if do_open_paths {
            // C# ConfigureGamePaths 2976-2980：读 GamePaths.txt（C# Encoding.UTF8 自动剥 BOM）。
            let text = std::fs::read_to_string(portable_in.root.join("GamePaths.txt"))
                .unwrap_or_default();
            let text = tm_core::naming::strip_bom(&text);
            let lines: Vec<String> = text
                .split('\n')
                .map(|l| l.trim_end_matches('\r').to_string())
                .collect();
            let mut st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
            st.paths_dlg = Some(PathsData {
                lines,
                caret_line: 0,
                caret_col: 0,
                scroll: 0.0,
            });
            st.caret_on = true; // 打开即见插入符（闪烁相位由 poll 驱动）
            st.dirty = true;
        }
        if do_browse {
            // v0.9.17 SHBrowseForFolderW 模态选目录（UI 线程，等同 C# 弹对话框）；
            // 选中 → 作为独立新行填入文本框，用户再点"保存并检索"。
            if let Some(dir) = tm_platform::win::clipboard::pick_folder() {
                let mut st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(d) = st.paths_dlg.as_mut() {
                    paths_insert_line(d, &dir);
                    st.dirty = true;
                }
            }
        }
        if do_paths_saved {
            // C# 3026：保存成功后 StartPlatformScan() ≙ 重扫 + 后台平台检测。
            if let Some(dir) = f5_dir.clone() {
                refresh_scan(&f5_shared, &dir, writable, &f5_tx);
            }
        }
        if let Some(installed_only) = do_check_updates {
            // C# CheckUpdates 3091-3098：跳过 "(未整理)"；installedOnly 跳过无平台标记游戏；按游戏名去重。
            let items: Vec<updates::CheckItem> = {
                let st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
                let mut seen = std::collections::HashSet::new();
                st.rows
                    .iter()
                    .filter(|r| {
                        r.game != tm_core::model::UNSORTED
                            && (!installed_only || r.platform.is_some())
                            && seen.insert(r.game.clone())
                    })
                    .map(|r| updates::CheckItem {
                        game: r.game.clone(),
                        local_max: r.local_max,
                    })
                    .collect()
            };
            if items.is_empty() {
                let mut st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
                st.modal = Some(ModalData {
                    caption: "游戏修改器更新".to_string(),
                    text: "没有可检查的游戏。".to_string(),
                    yes_no: false,
                    warn: false,
                    tag: None,
                });
                st.dirty = true;
            } else {
                // C# 3106-3109：ProgressForm("正在检查 FLiNG 更新...", "新版本")，可取消。
                let cancel = Arc::new(AtomicBool::new(false));
                {
                    let mut st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
                    st.busy = true;
                    st.progress = Some(ProgressData {
                        title: "正在检查 FLiNG 更新...".to_string(),
                        text: String::new(),
                        done: 0,
                        total: items.len(),
                        cancel: Some(Arc::clone(&cancel)),
                    });
                    st.dirty = true;
                }
                let tx_c = menu_tx.clone();
                std::thread::spawn(move || {
                    let fetcher = match http::HttpFetcher::new() {
                        Ok(f) => f,
                        Err(_) => {
                            let _ = tx_c.send(UiEvent::CheckDone(None));
                            return;
                        }
                    };
                    let mut results: BTreeMap<String, FlingInfo> = BTreeMap::new();
                    let (mut done, mut found) = (0usize, 0usize);
                    for it in &items {
                        if cancel.load(Ordering::SeqCst) {
                            break;
                        }
                        // C# 3120：逐个检查以便及时取消；has_update 已含 2 天阈值。
                        if let Some(fi) =
                            updates::check_updates(&fetcher, std::slice::from_ref(it))
                                .into_values()
                                .next()
                        {
                            if fi.has_update {
                                found += 1;
                            }
                            results.insert(it.game.clone(), fi);
                        }
                        done += 1;
                        let _ = tx_c.send(UiEvent::BatchStep(
                            done,
                            it.game.clone(),
                            found,
                            "新版本",
                        ));
                        std::thread::sleep(std::time::Duration::from_millis(150));
                    }
                    // C# 3139：取消 → 不合并、不弹完成框（进度框主线程已关）。
                    let _ = tx_c.send(UiEvent::CheckDone(if cancel.load(Ordering::SeqCst) {
                        None
                    } else {
                        Some(results)
                    }));
                });
            }
        }
        if let Some(installed_only) = do_fetch_missing {
            // C# FetchMissingCovers 1857-1959：过滤 → plan_missing（副作用：删重复封面）→ 提示/确认/直接抓。
            let games: Vec<String> = {
                let st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
                let mut seen = std::collections::HashSet::new();
                st.rows
                    .iter()
                    .filter(|r| {
                        r.game != tm_core::model::UNSORTED
                            && (!installed_only || r.platform.is_some())
                            && seen.insert(r.game.clone())
                    })
                    .map(|r| r.game.clone())
                    .collect()
            };
            let dir = f5_dir.clone().unwrap_or_default();
            let plan = covers::plan_missing(&games, &covers::covers_dir(&dir));
            let todo: Vec<(String, Option<String>)> = {
                let st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
                plan.todo
                    .iter()
                    .filter_map(|g| {
                        st.rows
                            .iter()
                            .find(|r| r.game == *g)
                            .map(|r| (r.game.clone(), r.cn.clone()))
                    })
                    .collect()
            };
            if todo.is_empty() {
                // C# 1874-1881：无缺封面 → 信息框
                let text = if installed_only {
                    "本机已安装的游戏都已有封面，也没有需要更新的手工获取游戏。"
                } else {
                    "所有游戏都已有封面，也没有需要更新的手工获取游戏。"
                };
                let mut st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
                st.modal = Some(ModalData {
                    caption: "获取封面".to_string(),
                    text: text.to_string(),
                    yes_no: false,
                    warn: false,
                    tag: None,
                });
                st.dirty = true;
            } else if todo.len() > 20 {
                // C# 1947-1955：>20 个先 YesNo 确认（dupNote/upNote 分支拼接）
                let dup_note = plan.has_dups;
                let manual_count = plan.manual_update.len();
                let mut text = format!(
                    "{}中将从 Steam 获取 {} 个游戏的封面，可能需要几分钟。\n获取不到的游戏会使用自动生成的封面。",
                    if installed_only { "本机已安装的游戏" } else { "所有游戏" },
                    plan.missing.len(),
                );
                if dup_note {
                    text.push_str("\n检测到部分游戏共用了同一张封面，将一并重新获取。");
                }
                if manual_count > 0 {
                    text.push_str(&format!(
                        "\n其中 {manual_count} 个是之前手工获取的游戏，将按记录的 Steam 信息静默更新；找不到的会保持原有封面和名称不变。"
                    ));
                }
                text.push_str("\n\n是否继续？");
                let mut st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
                st.modal = Some(ModalData {
                    caption: "获取封面".to_string(),
                    text,
                    yes_no: true,
                    warn: false,
                    tag: Some(ModalTag::MissingCoverConfirm(todo)),
                });
                st.dirty = true;
            } else {
                do_missing_start = Some(todo);
            }
        }
        if let Some(pairs) = do_missing_start {
            // C# FetchCovers(todo, false) 1977：ProgressForm + 后台批量抓取（可取消）。
            // 偏差（记入提交信息）：不复用 fetch_covers（其进度回调跨线程），手写循环。
            let dir = f5_dir.clone().unwrap_or_default();
            let cancel = Arc::new(AtomicBool::new(false));
            {
                let mut st = f5_shared.lock().unwrap_or_else(|e| e.into_inner());
                st.busy = true;
                st.progress = Some(ProgressData {
                    title: "正在从 Steam 获取封面...".to_string(),
                    text: String::new(),
                    done: 0,
                    total: pairs.len(),
                    cancel: Some(Arc::clone(&cancel)),
                });
                st.dirty = true;
            }
            let tx_c = menu_tx.clone();
            std::thread::spawn(move || {
                let mut names: Vec<(String, String)> = Vec::new();
                let fetcher = match http::HttpFetcher::new() {
                    Ok(f) => f,
                    Err(_) => {
                        let _ = tx_c.send(UiEvent::CoverBatch(names));
                        return;
                    }
                };
                let cdir = covers::covers_dir(&dir);
                let _ = std::fs::create_dir_all(&cdir);
                let mut ids = covers::load_cover_ids(&covers::cover_ids_path(&cdir));
                let (mut done, mut ok) = (0usize, 0usize);
                for (g, cn) in &pairs {
                    if cancel.load(Ordering::SeqCst) {
                        break;
                    }
                    // C# FetchCovers 单游戏：英文名搜；失败且 cn 有效再按中文名搜（2006）。
                    let mut got = covers::try_fetch_steam_cover(&fetcher, &cdir, g, g, &mut ids);
                    if got.is_none() {
                        if let Some(c) = cn.as_deref().filter(|c| !c.is_empty() && *c != g.as_str()) {
                            got = covers::try_fetch_steam_cover(&fetcher, &cdir, g, c, &mut ids);
                        }
                    }
                    if let Some(o) = got {
                        ok += 1;
                        if let Some(c) = o.cn {
                            names.push((g.clone(), c));
                        }
                    }
                    done += 1;
                    let _ = tx_c.send(UiEvent::BatchStep(done, g.clone(), ok, "成功"));
                }
                // 收尾复用 CoverBatch：save _cover_names + 更新 rows.cn + 重扫。
                let _ = tx_c.send(UiEvent::CoverBatch(names));
            });
        }
    };

    run_live(initial, dark_title, !serve, poll, on_input)
}

/// F5 / 工具栏刷新按钮（C# btnRefresh 655：清封面缓存 → 重扫 → PruneNegativeCache → StartPlatformScan）。
/// UI 线程内调用：只做本地重扫与调度，Steam 检测放后台线程（契约 §4）。
/// 打开 FLiNG 信息对话框（C# ShowFlingInfo 3456）。
/// "添加新游戏"入口 game=None：q 空不自动加载，只显示提示文案；
/// "查看 FLiNG 修改器信息"入口 game=Some(g)：预填并立即发起加载。
/// 返回工作线程请求 (gen, q)；None = 无需加载。
fn fling_open(st: &mut UiState, game: Option<String>) -> Option<(u64, String)> {
    st.fling_gen += 1;
    let gen = st.fling_gen;
    let (q, title, loading) = match &game {
        Some(g) => (g.clone(), format!("正在搜索 FLiNG：{g} ..."), true),
        None => (
            String::new(),
            "输入游戏名回车搜索，或粘贴 FLiNG 页面链接回车直达".to_string(),
            false,
        ),
    };
    st.fling_dlg = Some(FlingData {
        game,
        caret: q.chars().count(),
        q: q.clone(),
        q_focus: false,
        title,
        files: Vec::new(),
        sel: None,
        scroll: 0.0,
        final_link: String::new(),
        loading,
        gen,
    });
    st.dirty = true;
    if loading {
        Some((gen, q))
    } else {
        None
    }
}

/// 发起一次 FLiNG 页面加载（C# load() 3682：q 空返回）。返回工作线程请求。
fn fling_start_load(st: &mut UiState) -> Option<(u64, String)> {
    let q = st.fling_dlg.as_ref()?.q.trim().to_string();
    if q.is_empty() {
        return None;
    }
    st.fling_gen += 1;
    let gen = st.fling_gen;
    let d = st.fling_dlg.as_mut().unwrap();
    d.gen = gen;
    d.q = q.clone();
    d.caret = d.q.chars().count();
    d.loading = true;
    d.files.clear();
    d.sel = None;
    d.scroll = 0.0;
    d.final_link = String::new();
    d.title = if q.to_ascii_lowercase().starts_with("http") {
        "正在加载 FLiNG 页面...".to_string()
    } else {
        format!("正在搜索 FLiNG：{q} ...")
    };
    Some((gen, q))
}

/// 下载成功弹窗关闭后续弹的"检索封面"确认（C# 3659-3666）。
fn cover_confirm_modal(gname: &str) -> ModalData {
    ModalData {
        caption: "检索封面".to_string(),
        text: format!(
            "是否现在联网检索“{gname}”的封面与平台信息？\n（检索失败可稍后右键该游戏选“获取/更新封面”重试）"
        ),
        yes_no: true,
        warn: false,
        tag: Some(ModalTag::CoverConfirm(gname.to_string())),
    }
}

/// 点击/Enter 列表行 → 解析下载参数（C# download 3554-3607）。
/// 本地无该游戏目录时走 YesNo 确认模态（返回 None，点"是"后再启动下载）；
/// 已有目录则直接返回待下载参数。
fn fling_resolve_row(st: &mut UiState, dir: Option<&Path>, idx: usize) -> Option<PendingDl> {
    let (game, final_link) = match st.fling_dlg.as_ref() {
        Some(d) => (d.game.clone(), d.final_link.clone()),
        None => return None,
    };
    let ff = match st.fling_dlg.as_ref().and_then(|d| d.files.get(idx).cloned()) {
        Some(ff) => ff,
        None => return None,
    };
    // C# 3557-3576：无游戏名 → 先按规范化名匹配已有游戏；否则标题截 " Trainer" 推断
    let gname = match game {
        Some(g) => g,
        None => {
            let norm = fling_normalize(&ff.title);
            let found = if norm.is_empty() {
                None
            } else {
                st.rows
                    .iter()
                    .find(|r| fling_normalize(&r.game) == norm)
                    .map(|r| r.game.clone())
            };
            found.unwrap_or_else(|| {
                let mut g = ff.title.clone();
                if let Some(low) = g.to_lowercase().find(" trainer") {
                    g.truncate(low);
                }
                let g = clean_game_name(&g);
                let g = g.replace('.', " ").replace("  ", " ").trim().to_string();
                if g.is_empty() {
                    ff.title.clone()
                } else {
                    g
                }
            })
        }
    };
    let folder = st
        .rows
        .iter()
        .find(|r| r.game == gname)
        .map(|r| r.folder.clone());
    let is_new = !folder.as_ref().is_some_and(|f| f.is_dir());
    let folder = if is_new {
        match dir {
            Some(root) => root.join(&gname),
            None => {
                st.modal = Some(ModalData {
                    caption: "下载修改器".to_string(),
                    text: "修改器目录未设置。".to_string(),
                    yes_no: false,
                    warn: true,
                    tag: None,
                });
                return None;
            }
        }
    } else {
        folder.unwrap()
    };
    let safe_name = {
        let s = sanitize_download_name(&ff.title);
        if s.is_empty() {
            "Trainer-FLiNG".to_string()
        } else {
            s
        }
    };
    let pend = PendingDl {
        title: ff.title,
        url: ff.url,
        gname,
        folder,
        is_new,
        referer: final_link,
        safe_name,
    };
    if is_new {
        // C# 3595-3605：YesNo 确认；点"是"后才建目录并下载
        st.modal = Some(ModalData {
            caption: "下载修改器".to_string(),
            text: format!(
                "本地没有“{}”的修改器目录。\n将在修改器目录下新建文件夹并下载该修改器，随后自动扫描登记并尝试获取封面，是否继续？",
                pend.gname
            ),
            yes_no: true,
            warn: false,
            tag: Some(ModalTag::DlConfirm(pend)),
        });
        None
    } else {
        Some(pend)
    }
}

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
        // v0.9.28/0.9.29：搜到游戏信息 = 有封面或有中文名；都没有的未安装游戏
        // 紧跟已安装组之后（排在有信息的未安装游戏前面）。
        has_info: r.cover.is_some() || r.cn.is_some(),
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
        // C# RunSelected 4077：chkAdmin.Checked → psi.Verb = "runas"；失败弹 DarkMsg 警告。
        if let Err(e) = tm_platform::win::shell::run_trainer(&p.to_string_lossy(), st.admin) {
            st.modal = Some(ModalData {
                caption: "修改器管理器".to_string(),
                text: format!("无法运行:\r\n{e}"),
                yes_no: false,
                warn: true,
                tag: None,
            });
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
        // v0.9.20：首项计数前缀"已装 X/"——已安装 = 有平台标记（与"仅本机已安装"同口径）；
        // 统计范围与当前过滤后的游戏列表一致（gl）。
        let installed_cnt = gl.iter().filter(|&&gi| rows[gi].platform.is_some()).count();
        let mut left_items = vec![GameItem {
            title: "全部游戏".to_string(),
            cn: None,
            count: flat.len(),
            installed: true,
            installed_count: Some(installed_cnt),
            is_all: true,
            mark: None,
            fling: None,
            platform: None,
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
            // v0.9.16：FLiNG 有未确认新版本 → 行 2 红胶囊（与图块"更"角标
            // 同条件 has_update && !seen，两侧同步；C# 4252 红胶囊的等价物）。
            let fling_pill = fling.get(&r.game).and_then(|fi| {
                if fi.has_update && !fi.seen {
                    fi.modified.map(|d| d.format("%m-%d").to_string())
                } else {
                    None
                }
            });
            left_items.push(GameItem {
                title: r.game.clone(),
                cn: r.cn.clone(),
                count: counts[r.game.as_str()],
                installed: r.platform.is_some(),
                installed_count: None,
                is_all: false,
                mark,
                fling: fling_pill,
                platform: r.platform,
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
                    // v0.9.16：角标与左侧列表同步——FLiNG 未确认新版本 → 红"更"
                    // （列表行 2 红胶囊同条件）；fresh "upd" 标记（下载到新修改器）
                    // → 绿"新"（列表绿"新增"胶囊）。"入库"（new）标记两侧都不显示
                    // （v0.9.14 用户要求，图块此前漏同步）。
                    let badge = match fling.get(&r.game) {
                        Some(fi) if fi.has_update && !fi.seen => Some(BadgeKind::Fling),
                        _ => marks.get(&r.game).and_then(|&(k, d)| {
                            if k == BadgeKind::Upd && is_fresh(d, today) {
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
                    // v0.9.2：平台标记移出副标题，改画在封面左上角胶囊。
                    sub.push(format_size(r.size));
                    // C# tileTip 4000/4015：FLiNG 有新版本 → 悬停提示新版本日期。
                    let tip = match fling.get(&r.game) {
                        Some(fi) if fi.has_update => {
                            fi.modified.map(|d| format!("FLiNG 有新版本 {}", d.format("%Y-%m-%d")))
                        }
                        _ => None,
                    };
                    TileItem {
                        title: r.game.clone(),
                        subtitle: Some(sub.join(" · ")),
                        installed: r.platform.is_some(),
                        platform: r.platform,
                        badge,
                        cover: r.cover.clone(),
                        tip,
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
    // v0.9.16：过滤结果集变化后钳制残留滚动量——否则搜索把列表缩到几条时，
    // 旧 scroll_left 会把全部行裁掉，左列表显示空白（此前搜索+滚动组合可复现）。
    {
        let count_l = st.vis_games.len() as f32 + 1.0;
        let view_h = (st.cli_h - game_list_top() - STATUS_H).max(0.0);
        st.scroll_left = clamp_scroll(st.scroll_left, count_l * GAME_ITEM_H, view_h);
    }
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
        "{}    |    共 {gl_len} 款游戏 / {total} 个修改器文件，当前显示 {flat_len} 项    |    v{}",
        st.root,
        env!("CARGO_PKG_VERSION")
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
            admin: st.admin,
        }),
        list: list.map(|rows_| ListFrame { rows: rows_, selected: list_sel }),
        status: Some(status),
        scroll: ScrollFrame { left: st.scroll_left, right: st.scroll_right },
        mouse: st.mouse,
        sb_drag: st.drag_sb.map(|(s, _)| s),
        ctx_menu: st
            .ctx_menu
            .map(|(x, y)| CtxMenuFrame { items: menu_items(), x, y }),
        // 工具栏三菜单弹层（锚点 x 在点击时取自按钮 rect，y 恒为 TOOLBAR_H）
        tb_menu: st
            .tb_menu
            .map(|(kind, x)| CtxMenuFrame { items: tb_menu_items(kind), x, y: TOOLBAR_H }),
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
        // 安装路径设置对话框（C# ConfigureGamePaths 2941；文本框焦点恒在 → 插入符常亮）
        paths: st.paths_dlg.as_ref().map(|d| PathsFrame {
            caption: "安装路径设置".to_string(),
            lines: d.lines.clone(),
            caret_line: d.caret_line,
            caret_col: d.caret_col,
            caret_on: st.caret_on,
            scroll: d.scroll,
        }),
        // C# ShowFlingInfo 3456：文件列表两列（修改器文件 / 日期 yyyy-MM-dd）
        fling: st.fling_dlg.as_ref().map(|d| FlingFrame {
            caption: "FLiNG 修改器信息".to_string(),
            query: d.q.clone(),
            caret: d.caret,
            caret_on: st.caret_on && d.q_focus,
            q_focus: d.q_focus,
            title: d.title.clone(),
            files: d
                .files
                .iter()
                .map(|f| FlingFileRow {
                    title: f.title.clone(),
                    date: f
                        .date
                        .map(|dt| dt.format("%Y-%m-%d").to_string())
                        .unwrap_or_default(),
                })
                .collect(),
            sel: d.sel,
            scroll: d.scroll,
        }),
    }
}