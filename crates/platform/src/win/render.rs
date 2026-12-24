//! D2D + DirectWrite 渲染（契约 §4.3）。
//! - 所有坐标按设备像素计算（逻辑坐标 × dpi scale），PerMonitorV2 下 200% 不糊。
//! - 设备丢失：EndDraw 的 HRESULT 交给 `GfxMonitor`，仅重建渲染资源，永不触碰网络。
//! - 封面位图由 `rt.CreateBitmap` 从 CPU 预乘缓冲上传，缓存键 (标题, 置灰)；
//!   设备重建后缓存一并作废（位图与旧设备绑定）。

use std::collections::HashMap;

use image::RgbaImage;
use tm_core::model::{BadgeKind, Platform};

use crate::cover;
use crate::device::{Action, GfxMonitor};
use crate::theme::{Color, Palette};
use crate::win::toolbar::{Rect, ToolbarLayout, DATE_OPTIONS, TOOLBAR_H, WINBTN_W};

use windows::core::w;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetCursorPos, GetWindowRect, IsZoomed};

/// 双视图：封面图标墙 / 训练器文件列表（C# 的 cover-icon view 与 trainer-file-list view）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ViewMode {
    Tiles,
    List,
}

/// 单个条目。cover 为任意尺寸原图，渲染层负责降采样+中心裁剪+置灰+预乘。
#[derive(Clone)]
pub struct TileItem {
    pub title: String,
    pub subtitle: Option<String>,
    pub installed: bool,
    /// 平台标记（v0.9.2：画在封面左上角胶囊，C# 4327-4329 配色）。
    pub platform: Option<Platform>,
    pub badge: Option<BadgeKind>,
    pub cover: Option<RgbaImage>,
    /// 悬停提示（C# tileTip 4015-4016："FLiNG 有新版本 yyyy-MM-dd"；None = 无）。
    pub tip: Option<String>,
}

/// 工具栏一帧只读快照（app 的 ToolbarState 投影）。
#[derive(Clone)]
pub struct ToolbarFrame {
    pub query: String,
    /// 时间下拉当前下标（DATE_OPTIONS）。
    pub date_idx: usize,
    /// 时间下拉展开。
    pub date_open: bool,
    /// 搜索框聚焦（画光标）。
    pub focus_search: bool,
    pub caret_on: bool,
}

/// 左面板游戏列表项（C# GameListBox owner-draw，ItemHeight=58）。
#[derive(Clone)]
pub struct GameItem {
    /// 英文名（"全部游戏"项为"全部游戏"）。
    pub title: String,
    pub cn: Option<String>,
    pub count: usize,
    pub installed: bool,
    /// v0.9.20 "全部游戏"行：Some(已安装数) → 计数画成 "(已装/总)"；
    /// 普通游戏行 None → "(count)"。已安装 = 有平台标记（Steam/Epic/PC）。
    pub installed_count: Option<usize>,
    /// 首项"全部游戏"：画蓝紫四格图标而非封面。
    pub is_all: bool,
    /// 标记 pill（"新增 MM-DD" 绿 / "更新 MM-DD" 橙）：(是否更新, "MM-DD")；None = 无标记。
    pub mark: Option<(bool, String)>,
    /// FLiNG 有未确认新版本（v0.9.16，C# 4252-4323 红胶囊的等价物）：
    /// Some("MM-DD") → 行 2 右侧红胶囊"有新版本 MM-DD"，替代平台标记；
    /// 与图块右上"更"角标同条件（has_update && !seen），保证两侧同步。
    pub fling: Option<String>,
    /// 平台标记（v0.9.2：行 2 右侧胶囊，与图块左上角同款配色）。
    pub platform: Option<Platform>,
    pub cover: Option<RgbaImage>,
}

/// 文件列表一行（C# lvFiles Details 行）。
#[derive(Clone)]
pub struct FileRow {
    pub name: String,
    /// 格式化后的修改时间（yyyy-MM-dd HH:mm）。
    pub modified: String,
    /// 格式化后的大小（FormatSize）。
    pub size: String,
    pub game: String,
    /// 同游戏最新修改器 → 名称列右侧绿色"新"pill。
    pub latest: bool,
    pub installed: bool,
    pub cover: Option<RgbaImage>,
}

/// 滚动偏移（逻辑像素，内容上移量；负值夹取为 0）。
#[derive(Clone, Copy, Default)]
pub struct ScrollFrame {
    pub left: f32,
    pub right: f32,
}

/// 左面板一帧快照（None = 不画，如骨架 demo）。
#[derive(Clone)]
pub struct LeftFrame {
    /// "游戏列表 (N)"标题条文字。
    pub header: String,
    pub items: Vec<GameItem>,
    pub selected: Option<usize>,
}

/// 右侧工具栏一帧快照（运行/打开修改器文件夹/排序下拉）。
#[derive(Clone)]
pub struct RightBarFrame {
    /// 图块视图（决定按钮布局；运行按钮隐藏）。
    pub tiles: bool,
    pub sort_idx: usize,
    pub sort_open: bool,
    /// "以管理员运行"复选框勾选态（C# chkAdmin.Checked → psi.Verb="runas"）。
    pub admin: bool,
}

/// 文件列表一帧快照。
#[derive(Clone)]
pub struct ListFrame {
    pub rows: Vec<FileRow>,
    pub selected: Option<usize>,
}

/// 右键菜单一帧快照（C# lstGames ContextMenuStrip；窗口内 overlay 实现，
/// 偏差记入提交信息：不是 OS 级弹出菜单）。
#[derive(Clone)]
pub struct CtxMenuFrame {
    /// (文字, 是否分隔条)——与 app 的动作下标一一对应。
    pub items: Vec<(String, bool)>,
    /// 期望弹出点（右键处，逻辑像素）。
    pub x: f32,
    pub y: f32,
}

/// DarkMsg 模态框一帧快照（C# DarkMsgForm；窗口内 overlay 实现）。
#[derive(Clone)]
pub struct ModalFrame {
    pub caption: String,
    pub text: String,
    /// 是/否 双按钮；false = 单"确定"。
    pub yes_no: bool,
    /// true = 警告（橙三角+!）；false = 信息（蓝圆+i）。
    pub warn: bool,
}

/// 输入对话框一帧快照（C# FetchCoverManual 2055；窗口内 overlay 实现）。
#[derive(Clone)]
pub struct InputFrame {
    /// 标题栏文字（C# dlg.Text = "手动获取封面"）。
    pub caption: String,
    /// 正文粗体标题行（为“…”获取封面）。
    pub title: String,
    /// 提示行（输入在 Steam 商店能搜到的游戏名称…）。
    pub hint: String,
    /// 当前文本。
    pub text: String,
    /// 插入符位置（字符下标）。
    pub caret: usize,
    /// 插入符是否显示（闪烁；app 侧定时翻转）。
    pub caret_on: bool,
}

/// 进度对话框一帧快照（C# ProgressForm 4643；窗口内 overlay 实现）。
#[derive(Clone)]
pub struct ProgressFrame {
    /// 标题栏文字（C# AddTitleBar title，如"正在从 Steam 获取封面..."）。
    pub title: String,
    /// 状态行（C# lblItem 文本；空 = 尚无 Report）。
    pub text: String,
    pub done: usize,
    pub total: usize,
}

/// 安装路径设置对话框一帧快照（C# ConfigureGamePaths 2941；窗口内 overlay 实现）。
#[derive(Clone)]
pub struct PathsFrame {
    /// 标题栏文字（"安装路径设置"）。
    pub caption: String,
    /// 多行文本内容（C# txt Multiline；app 已剥 BOM）。
    pub lines: Vec<String>,
    /// 插入符所在行。
    pub caret_line: usize,
    /// 插入符所在列（字符下标）。
    pub caret_col: usize,
    /// 插入符闪烁相位（聚焦时恒显示，恒真）。
    pub caret_on: bool,
    /// 文本区滚动量（逻辑像素）。
    pub scroll: f32,
}

/// FLiNG 信息对话框文件列表行（app 侧已把日期格式化为 "yyyy-MM-dd"，空 = 无日期）。
#[derive(Clone)]
pub struct FlingFileRow {
    pub title: String,
    pub date: String,
}

/// FLiNG 信息对话框（C# ShowFlingInfo 3456：搜索框 + 状态行 + 附件列表；
/// 窗口内 overlay 实现，偏差记提交信息）。
#[derive(Clone)]
pub struct FlingFrame {
    /// 标题栏文字（"FLiNG 修改器信息"）。
    pub caption: String,
    /// 搜索框内容。
    pub query: String,
    /// 插入符（字符下标）。
    pub caret: usize,
    /// 插入符闪烁相位。
    pub caret_on: bool,
    /// 搜索框聚焦（true 才画插入符）。
    pub q_focus: bool,
    /// lblTitle 状态行（加载/结果提示）。
    pub title: String,
    /// 文件列表行。
    pub files: Vec<FlingFileRow>,
    /// 选中行下标。
    pub sel: Option<usize>,
    /// 列表滚动量（逻辑像素）。
    pub scroll: f32,
}

/// 一帧不可变快照：主线程泵消息，渲染只读快照（契约 §4 线程模型）。
#[derive(Clone)]
pub struct FrameSnapshot {
    pub mode: ViewMode,
    pub items: Vec<TileItem>,
    pub palette: Palette,
    pub selected: Option<usize>,
    /// 顶部工具栏（None = 不画，如 serve 隐藏实例/骨架 demo）。
    pub toolbar: Option<ToolbarFrame>,
    /// 左面板游戏列表（None = 全宽单面板，如骨架 demo）。
    pub left: Option<LeftFrame>,
    pub rightbar: Option<RightBarFrame>,
    /// 文件列表（mode = List 时 Some；None = 不画）。
    pub list: Option<ListFrame>,
    /// 底部状态栏文字（None = 不画）。
    pub status: Option<String>,
    pub scroll: ScrollFrame,
    /// 鼠标位置（逻辑像素客户端坐标；None = 在窗口外）。悬停高亮用。
    pub mouse: Option<(f32, f32)>,
    /// 正在拖拽 thumb 的滚动条（0 = 左游戏列表，1 = 右文件列表；拖拽中 thumb 用 ColThumbHi）。
    pub sb_drag: Option<u8>,
    /// 右键菜单（None = 不画；盖在所有面板之上）。
    pub ctx_menu: Option<CtxMenuFrame>,
    /// 工具栏按钮弹层菜单（None = 不画；目录选择/修改器更新/获取封面，
    /// C# ShowDirOptionsMenu 1825 等；复用 CtxMenuFrame 绘制）。
    pub tb_menu: Option<CtxMenuFrame>,
    /// FLiNG 信息对话框（None = 不画；C# ShowFlingInfo，overlay 实现，
    /// 画在右键菜单之后、模态之前——确认模态盖在弹窗上）。
    pub fling: Option<FlingFrame>,
    /// DarkMsg 模态框（None = 不画；最顶层，期间其余输入被 app 忽略）。
    pub modal: Option<ModalFrame>,
    /// 输入对话框（None = 不画；期间其余输入被 app 忽略，仅本框可交互）。
    pub input: Option<InputFrame>,
    /// 进度对话框（None = 不画；期间仅"取消"/✕ 可点，C# ShowDialog 语义）。
    pub progress: Option<ProgressFrame>,
    /// 安装路径设置对话框（None = 不画；C# ConfigureGamePaths，多行文本编辑态）。
    pub paths: Option<PathsFrame>,
}

#[derive(Debug)]
pub enum GfxError {
    /// 初始化失败（工厂/渲染目标创建）。
    Init(String),
    /// 连续设备丢失超限，上层应提示退出渲染。
    Fatal(String),
}

impl std::fmt::Display for GfxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GfxError::Init(m) => write!(f, "D2D 初始化失败: {m}"),
            GfxError::Fatal(m) => write!(f, "渲染设备持续丢失: {m}"),
        }
    }
}
impl std::error::Error for GfxError {}

// ---- 布局常量（逻辑像素） ----
// 磁贴/区域几何与命中测试共用 win/layout.rs（渲染与点击同一来源，杜绝漂移）。
use crate::win::layout::{
    est_text_w, list_cols, sb_geom, tile_index_at, SbGeom, CARD_PAD, COVER, FILE_HEADER_H,
    FILE_ROW_H, FILE_THUMB, GAME_HEADER_H, GAME_ITEM_H, GAP, LEFT_W, MARGIN, RIGHTBAR_H, RIGHT_X,
    SB_W, RightBarLayout, STATUS_H, SUB_H, TITLE_H,
};
use tm_core::view::SORT_OPTIONS;

const BADGE_W: f32 = 30.0;
const BADGE_H: f32 = 16.0;

/// 工具栏 primary 按钮（C# MakeButton 1160-1176：蓝渐变 0x2189FF→0x0A6FE0 取纯色）。
const PRIMARY: Color = Color(0x21, 0x89, 0xFF);
/// primary 按钮悬停（C# 1173：MouseOverBackColor 0x47A4FF）。
const PRIMARY_HOVER: Color = Color(0x47, 0xA4, 0xFF);
/// 关闭按钮悬停（Win11 系统标题栏同款红 0xC42B1C）。
const CLOSE_HOVER: Color = Color(0xC4, 0x2B, 0x1C);

/// 悬停命中测试（逻辑像素坐标；渲染层自算，与 app 输入只传鼠标位置）。
fn hovered(mouse: Option<(f32, f32)>, x: f32, y: f32, w: f32, h: f32) -> bool {
    matches!(mouse, Some((mx, my)) if mx >= x && mx < x + w && my >= y && my < y + h)
}

fn color_f(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.0 as f32 / 255.0,
        g: c.1 as f32 / 255.0,
        b: c.2 as f32 / 255.0,
        a: 1.0,
    }
}

fn rect_f(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

pub struct Gfx {
    factory: ID2D1Factory,
    #[allow(dead_code)] // 必须持有：text format 的生命周期依赖它
    dw: IDWriteFactory,
    text_fmt: IDWriteTextFormat,
    small_fmt: IDWriteTextFormat,
    center_fmt: IDWriteTextFormat,
    /// 粗体 13px（游戏名/左面板标题条）。
    bold_fmt: IDWriteTextFormat,
    /// 粗体 10.5px 居中（pill 徽章文字）。
    pill_fmt: IDWriteTextFormat,
    /// 常规 13px（DarkMsg 正文，C# 9.75pt）。
    body_fmt: IDWriteTextFormat,
    /// 粗体 15px 居中（警告图标 "!"，C# 11pt Bold）。
    bang_fmt: IDWriteTextFormat,
    /// Georgia 粗斜体 17px 居中（信息图标 "i"，C# 13pt BoldItalic）。
    georgia_fmt: IDWriteTextFormat,
    rt: Option<ID2D1HwndRenderTarget>,
    hwnd: HWND,
    monitor: GfxMonitor,
    /// 缓存键 (标题, 置灰, 目标像素)——图块 96 / 左列表 42 / 文件列表 24。
    covers: HashMap<(String, bool, u32), ID2D1Bitmap>,
    frame: FrameSnapshot,
    width: u32,
    height: u32,
    scale: f32,
}

impl Gfx {
    pub fn new(hwnd: HWND, frame: FrameSnapshot) -> Result<Self, GfxError> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(
                D2D1_FACTORY_TYPE_SINGLE_THREADED,
                None,
            )
            .map_err(|e| GfxError::Init(format!("D2D1CreateFactory: {e}")))?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| GfxError::Init(format!("DWriteCreateFactory: {e}")))?;
            // v0.9.6（Strata 风格排版）：正文 12.5px、小字 10.5px、粗体标题 13.5px、
            // 弹窗正文 13.5px；Segoe UI 保持不变（与 Strata 的系统无衬线一致）。
            let text_fmt = dw
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.5,
                    w!("zh-cn"),
                )
                .map_err(|e| GfxError::Init(format!("CreateTextFormat: {e}")))?;
            text_fmt
                .SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)
                .map_err(|e| GfxError::Init(format!("SetParagraphAlignment: {e}")))?;
            let small_fmt = dw
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    10.5,
                    w!("zh-cn"),
                )
                .map_err(|e| GfxError::Init(format!("CreateTextFormat small: {e}")))?;
            small_fmt
                .SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)
                .map_err(|e| GfxError::Init(format!("SetParagraphAlignment small: {e}")))?;
            // 居中版（工具栏按钮/✕ 用）
            let center_fmt = dw
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.5,
                    w!("zh-cn"),
                )
                .map_err(|e| GfxError::Init(format!("CreateTextFormat center: {e}")))?;
            center_fmt
                .SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)
                .map_err(|e| GfxError::Init(format!("SetTextAlignment center: {e}")))?;
            // 垂直也居中（v0.9.1：原 NEAR 顶对齐导致工具栏按钮/✕ 文字偏上）
            center_fmt
                .SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)
                .map_err(|e| GfxError::Init(format!("SetParagraphAlignment center: {e}")))?;
            // 粗体 13.5px（游戏名/标题条；v0.9.6 Strata 风格标题略放大）
            let bold_fmt = dw
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    13.5,
                    w!("zh-cn"),
                )
                .map_err(|e| GfxError::Init(format!("CreateTextFormat bold: {e}")))?;
            bold_fmt
                .SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)
                .map_err(|e| GfxError::Init(format!("SetParagraphAlignment bold: {e}")))?;
            // 粗体 10.5px 居中（pill："新"/"新增 06-12"）
            let pill_fmt = dw
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    10.5,
                    w!("zh-cn"),
                )
                .map_err(|e| GfxError::Init(format!("CreateTextFormat pill: {e}")))?;
            pill_fmt
                .SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)
                .map_err(|e| GfxError::Init(format!("SetTextAlignment pill: {e}")))?;
            pill_fmt
                .SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)
                .map_err(|e| GfxError::Init(format!("SetParagraphAlignment pill: {e}")))?;
            // 常规 13.5px（DarkMsg 正文；v0.9.6 与 Strata 正文字号对齐）
            let body_fmt = dw
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    13.5,
                    w!("zh-cn"),
                )
                .map_err(|e| GfxError::Init(format!("CreateTextFormat body: {e}")))?;
            body_fmt
                .SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)
                .map_err(|e| GfxError::Init(format!("SetParagraphAlignment body: {e}")))?;
            // 粗体 15px 居中（警告三角里的 "!"）
            let bang_fmt = dw
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    15.0,
                    w!("zh-cn"),
                )
                .map_err(|e| GfxError::Init(format!("CreateTextFormat bang: {e}")))?;
            bang_fmt
                .SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)
                .map_err(|e| GfxError::Init(format!("SetTextAlignment bang: {e}")))?;
            // Georgia 粗斜体 17px 居中（信息圆里的 "i"）
            let georgia_fmt = dw
                .CreateTextFormat(
                    w!("Georgia"),
                    None,
                    DWRITE_FONT_WEIGHT_BOLD,
                    DWRITE_FONT_STYLE_ITALIC,
                    DWRITE_FONT_STRETCH_NORMAL,
                    17.0,
                    w!("zh-cn"),
                )
                .map_err(|e| GfxError::Init(format!("CreateTextFormat georgia: {e}")))?;
            georgia_fmt
                .SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)
                .map_err(|e| GfxError::Init(format!("SetTextAlignment georgia: {e}")))?;

            let dpi = GetDpiForWindow(hwnd);
            let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }; // v0.9.8 起为缓存默认值，实时查询见 scale()
            Ok(Gfx {
                factory,
                dw,
                text_fmt,
                small_fmt,
                center_fmt,
                bold_fmt,
                pill_fmt,
                body_fmt,
                bang_fmt,
                georgia_fmt,
                rt: None,
                hwnd,
                monitor: GfxMonitor::new(),
                covers: HashMap::new(),
                frame,
                width: 0,
                height: 0,
                scale,
            })
        }
    }

    /// 更新帧数据并重绘（主线程调用）。
    pub fn set_frame(&mut self, frame: FrameSnapshot) {
        self.frame = frame;
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    /// 当前 DPI 缩放（逻辑像素 → 设备像素），输入坐标换算用。
    /// v0.9.8：改为实时查询——PerMonitorV2 下窗口可被拖到不同缩放的屏幕、
    /// 用户也可随时改系统缩放；缓存值失效会让滚轮/点击坐标换算错位
    /// （滚轮 x 被放大 → 左侧列表被误判成右侧区域）。
    pub fn scale(&mut self) -> f32 {
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        self.scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        self.scale
    }

    /// 设备重建：释放渲染目标与全部封面位图（它们与丢失的设备绑定）。
    pub fn rebuild(&mut self) {
        self.rt = None;
        self.covers.clear();
        self.monitor.rebuild_done();
    }

    fn ensure_rt(&mut self, w: u32, h: u32) -> Result<(), GfxError> {
        if self.rt.is_some() {
            return Ok(());
        }
        let (w, h) = (w.max(1), h.max(1));
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 0.0,
                dpiY: 0.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let hw = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: self.hwnd,
                pixelSize: D2D_SIZE_U {
                    width: w,
                    height: h,
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let rt = self
                .factory
                .CreateHwndRenderTarget(&props as *const _, &hw as *const _)
                .map_err(|e| GfxError::Init(format!("CreateHwndRenderTarget: {e}")))?;
            self.width = w;
            self.height = h;
            self.rt = Some(rt);
            Ok(())
        }
    }

    /// 渲染一帧。返回 Err 表示需要上层处理（Fatal）；设备丢失会自动重建。
    pub fn render(&mut self) -> Result<(), GfxError> {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let (w, h) = ((rc.right - rc.left).max(0) as u32, (rc.bottom - rc.top).max(0) as u32);
        if w == 0 || h == 0 {
            return Ok(());
        }
        self.ensure_rt(w, h)?;
        if (w, h) != (self.width, self.height) {
            unsafe {
                let size = D2D_SIZE_U {
                    width: w,
                    height: h,
                };
                self.rt
                    .as_ref()
                    .unwrap()
                    .Resize(&size as *const _)
                    .map_err(|e| GfxError::Init(format!("Resize: {e}")))?;
            }
            self.width = w;
            self.height = h;
        }

        let rt = self.rt.as_ref().unwrap().clone();
        let s = self.scale(); // v0.9.8 实时 DPI（顺便刷新缓存字段）
        let pal = self.frame.palette;
        let frame = self.frame.clone();
        let has_bar = frame.toolbar.is_some();
        let client_w = w as f32;
        let client_h = h as f32;
        // 顶部工具栏占一条；有左面板时右侧再让出 rightTop 与状态栏
        let top = if has_bar { TOOLBAR_H * s } else { 0.0 };
        let status_top = (client_h - STATUS_H) * s;
        let has_left = frame.left.is_some();
        // 右侧内容区（无左面板 = 骨架 demo 全宽）
        let (rx, ry, rw, rh) = if has_left {
            let ry = if has_bar { (TOOLBAR_H + RIGHTBAR_H) * s } else { RIGHTBAR_H * s };
            (RIGHT_X * s, ry, client_w - RIGHT_X * s, status_top - ry)
        } else {
            (0.0, top, client_w, status_top - top)
        };
        let hr;

        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&color_f(pal.bg) as *const _));

            // 左面板游戏列表 + 分隔线（C# Splitter 1px ColBorder）
            if let Some(lf) = &frame.left {
                self.draw_left(&rt, lf, s, top, client_h);
                self.fill_rect(&rt, LEFT_W * s, top, 1.0, status_top - top, pal.border);
                // 自绘滚动条（C# DarkVScroll 盖在列表右缘；数据区不含标题条）
                let y0 = TOOLBAR_H + GAME_HEADER_H;
                let vh = client_h - STATUS_H - y0;
                let geom = sb_geom(vh, GAME_ITEM_H, lf.items.len(), frame.scroll.left);
                self.draw_sb(&rt, (LEFT_W - SB_W) * s, y0 * s, SB_W * s, vh * s, geom, frame.sb_drag == Some(0), s, pal);
            }
            match frame.mode {
                ViewMode::Tiles => self.draw_tiles(&rt, &frame, s, rx, ry, rw, rh),
                ViewMode::List => {
                    self.draw_list(&rt, &frame, s, rx, ry, rw, rh);
                    // 右文件列表滚动条（C# SyncScrollbars 只同步 lvFiles；图块视图无）
                    if let Some(lf) = &frame.list {
                        let y0 = TOOLBAR_H + RIGHTBAR_H;
                        let vh = client_h - STATUS_H - y0;
                        let geom = sb_geom(vh, FILE_ROW_H, lf.rows.len(), frame.scroll.right);
                        self.draw_sb(&rt, client_w - SB_W * s, y0 * s, SB_W * s, vh * s, geom, frame.sb_drag == Some(1), s, pal);
                    }
                }
            }
            if let Some(text) = &frame.status {
                self.draw_status(&rt, text, s, client_h);
            }
            // 右侧工具栏（排序弹层盖内容之上，须在内容后画）
            if let Some(rb) = &frame.rightbar {
                self.draw_rightbar(&rt, rb, s, client_w);
            }
            // 顶部工具栏（时间下拉弹层盖在内容之上）
            if let Some(tb) = &frame.toolbar {
                self.draw_toolbar(&rt, tb, s);
            }
            // 窗口按钮（v0.9.0 自绘 chrome：最小化/最大化·还原/关闭，右上三枚）
            self.draw_winbtns(&rt, s);
            // 右键菜单（overlay 最上层，C# ContextMenuStrip）
            if let Some(cm) = &frame.ctx_menu {
                self.draw_ctx_menu(&rt, cm, s, client_w / s, client_h / s, frame.mouse);
            }
            // 工具栏按钮弹层菜单（C# ShowDirOptionsMenu 等，ContextMenuStrip 同款）
            if let Some(tm) = &frame.tb_menu {
                self.draw_ctx_menu(&rt, tm, s, client_w / s, client_h / s, frame.mouse);
            }
            // FLiNG 信息对话框（C# ShowFlingInfo；确认模态在其上）
            if let Some(fd) = &frame.fling {
                self.draw_fling(&rt, fd, s, client_w / s, client_h / s, frame.mouse);
            }
            // DarkMsg 模态框（最顶层；C# DarkMsgForm）
            if let Some(md) = &frame.modal {
                self.draw_modal(&rt, md, s, client_w / s, client_h / s, frame.mouse);
            }
            // 输入对话框（C# FetchCoverManual；与模态互斥，app 保证）
            if let Some(f) = &frame.input {
                self.draw_input(&rt, f, s, client_w / s, client_h / s, frame.mouse);
            }
            // 进度对话框（C# ProgressForm）
            if let Some(f) = &frame.progress {
                self.draw_progress(&rt, f, s, client_w / s, client_h / s, frame.mouse);
            }
            // 安装路径设置对话框（C# ConfigureGamePaths 2941）
            if let Some(f) = &frame.paths {
                self.draw_paths(&rt, f, s, client_w / s, client_h / s, frame.mouse);
            }

            hr = rt.EndDraw(None, None);
        }

        // EndDraw 失败 → 设备状态检查（仅重建渲染资源，不动网络）
        if let Err(e) = hr {
            let code = e.code().0;
            match self.monitor.report(code) {
                Action::RebuildResources => {
                    self.rebuild();
                    Ok(())
                }
                Action::Abort => Err(GfxError::Fatal(format!("EndDraw: {e}"))),
                Action::Continue => Ok(()),
            }
        } else {
            Ok(())
        }
    }

    // ---- 内部绘制 ----

    fn fill_round(&self, rt: &ID2D1RenderTarget, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color) {
        unsafe {
            let brush = rt
                .CreateSolidColorBrush(&color_f(c) as *const _, None)
                .expect("CreateSolidColorBrush");
            let rr = D2D1_ROUNDED_RECT {
                rect: rect_f(x, y, w, h),
                radiusX: r,
                radiusY: r,
            };
            rt.FillRoundedRectangle(&rr as *const _, &brush);
        }
    }

    fn stroke_round(&self, rt: &ID2D1RenderTarget, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color) {
        unsafe {
            let brush = rt
                .CreateSolidColorBrush(&color_f(c) as *const _, None)
                .expect("CreateSolidColorBrush");
            let rr = D2D1_ROUNDED_RECT {
                rect: rect_f(x, y, w, h),
                radiusX: r,
                radiusY: r,
            };
            rt.DrawRoundedRectangle(&rr as *const _, &brush, 1.0, None);
        }
    }

    fn draw_text(
        &self,
        rt: &ID2D1RenderTarget,
        text: &str,
        fmt: &IDWriteTextFormat,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        c: Color,
    ) {
        if text.is_empty() {
            return;
        }
        let u16s: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let brush = rt
                .CreateSolidColorBrush(&color_f(c) as *const _, None)
                .expect("CreateSolidColorBrush");
            rt.DrawText(
                &u16s,
                fmt,
                &rect_f(x, y, w, h) as *const _,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// 封面位图（缓存键 = 标题+置灰+目标像素；设备重建后缓存清空）。
    /// px_logical 为逻辑像素边长：图块 96 / 左列表缩略图 42 / 文件列表缩略图 24。
    fn cover_bitmap(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        title: &str,
        cover: Option<&RgbaImage>,
        gray: bool,
        px_logical: f32,
    ) -> Option<ID2D1Bitmap> {
        let px = (px_logical * self.scale).max(1.0) as u32;
        let key = (title.to_string(), gray, px);
        if let Some(b) = self.covers.get(&key) {
            return Some(b.clone());
        }
        let img: RgbaImage = match cover {
            Some(src) => cover::cover_thumb(src, px, gray),
            None => cover::placeholder_gradient(px, title),
        };
        // v0.9.22：预乘 + BGRA 内存序（此前直接传 RGBA 字节序，红蓝互换致封面偏暗偏蓝）
        let prem = cover::to_premul_bgra(&img);
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0 * self.scale,
                dpiY: 96.0 * self.scale,
            };
            let b = rt
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: img.width(),
                        height: img.height(),
                    },
                    Some(prem.as_ptr() as *const _),
                    img.width() * 4,
                    &props as *const _,
                )
                .ok()?;
            self.covers.insert(key, b.clone());
            Some(b)
        }
    }

    fn draw_badge(&self, rt: &ID2D1RenderTarget, kind: BadgeKind, x: f32, y: f32, s: f32, pal: &Palette) {
        // v0.9.16：与左侧列表徽章同步——"新"=下载到新修改器（upd 标记，绿色，
        // 呼应列表"新增 MM-DD"胶囊与文件"新"pill）；"更"=FLiNG 有未确认新版本
        // （红色）。"入库"（new 标记）不再出现在图块角标上。
        let (text, bg) = match kind {
            BadgeKind::New => ("新", Color::rgb(0x30, 0xA4, 0x6C)),
            BadgeKind::Upd => ("新", Color::rgb(0x30, 0xA4, 0x6C)),
            BadgeKind::Fling => ("更", pal.badge),
        };
        self.fill_round(rt, x, y, BADGE_W * s, BADGE_H * s, 4.0 * s, bg);
        // v0.9.9 pill_fmt（粗体 10.5、水平+垂直居中）：原 small_fmt 左对齐顶对齐，
        // "新/更"字贴在徽章左上角，观感不居中。
        self.draw_text(
            rt,
            text,
            &self.pill_fmt,
            x,
            y,
            BADGE_W * s,
            BADGE_H * s,
            Color::rgb(0xFF, 0xFF, 0xFF),
        );
    }

    /// 平台标记胶囊（v0.9.2；C# 4324-4340 配色：Steam 浅蓝底深蓝字、
    /// Epic 白底黑字、PC 绿底白字）。x/y 为设备像素，内部按 s 缩放。
    /// v0.9.3：尺寸/圆角与右上角"新/更"徽章统一（BADGE_H 高、4px 圆角），
    /// 图块上贴封面角绘制，两角标位置对称。
    fn draw_platform_tag(&self, rt: &ID2D1RenderTarget, p: Platform, x: f32, y: f32, s: f32) {
        let label = p.as_str();
        let (bg, fg) = match p {
            Platform::Steam => (Color::rgb(0x66, 0xC0, 0xF4), Color::rgb(0x1B, 0x28, 0x38)),
            Platform::Epic => (Color::rgb(0xF2, 0xF2, 0xF2), Color::rgb(0x2A, 0x2A, 0x2A)),
            Platform::Pc => (Color::rgb(0x4C, 0xAF, 0x50), Color::rgb(0xFF, 0xFF, 0xFF)),
        };
        let w = (self.text_width(label, 10.5) + 14.0) * s;
        let h = BADGE_H * s;
        self.fill_round(rt, x, y, w, h, 4.0 * s, bg);
        self.draw_text_c(rt, label, &self.pill_fmt, x, y, w, h, fg);
    }

    /// 平台标记胶囊宽度（供行内截断让位；与 draw_platform_tag 同参数）。
    fn platform_tag_w(&self, p: Platform, s: f32) -> f32 {
        (self.text_width(p.as_str(), 10.5) + 14.0) * s
    }

    /// 图块墙（rx/ry/rw/rh = 内容区，逻辑×s 后的设备像素；滚动 = scroll.right）。
    fn draw_tiles(&mut self, rt: &ID2D1HwndRenderTarget, frame: &FrameSnapshot, s: f32, rx: f32, ry: f32, rw: f32, rh: f32) {
        let card_w = (COVER + CARD_PAD * 2.0) * s;
        let card_h = (COVER + CARD_PAD * 2.0 + TITLE_H + SUB_H) * s;
        let m = MARGIN * s;
        let g = GAP * s;
        let cols = (((rw) - 2.0 * m + g) / (card_w + g)).floor().max(1.0) as usize;
        // 网格水平居中：剩余空间均分两侧（与 tile_index_at 共用 tiles_origin_x）
        let ox = super::layout::tiles_origin_x(rw / s) * s;
        let scroll = frame.scroll.right * s;

        unsafe {
            let clip = rect_f(rx, ry, rw, rh);
            rt.PushAxisAlignedClip(&clip as *const _, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        for (i, item) in frame.items.iter().enumerate() {
            let row = (i / cols) as f32;
            let col = (i % cols) as f32;
            let x = rx + ox + col * (card_w + g);
            let y = ry + m + row * (card_h + g) - scroll;
            if y + card_h <= ry || y >= ry + rh {
                continue; // 视口外整卡剔除
            }
            let sel = frame.selected == Some(i);

            // 卡片底
            if sel {
                self.fill_round(rt, x, y, card_w, card_h, 8.0 * s, frame.palette.card_sel1);
            } else {
                self.fill_round(rt, x, y, card_w, card_h, 8.0 * s, frame.palette.card);
            }

            // 封面（未安装置灰，对应 C# ThumbBitmap + ColorMatrix）
            let cx = x + CARD_PAD * s;
            let cy = y + CARD_PAD * s;
            let cs = COVER * s;
            if let Some(b) = self.cover_bitmap(rt, &item.title, item.cover.as_ref(), !item.installed, COVER) {
                self.draw_bmp(rt, &b, cx, cy, cs, cs);
            }
            // 未安装：半透明遮罩压暗（C# 置灰之外的额外弱化，alpha 0.35 黑）
            if !item.installed {
                unsafe {
                    let brush = rt
                        .CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.35 } as *const _, None)
                        .expect("brush");
                    let rr = D2D1_ROUNDED_RECT {
                        rect: rect_f(cx, cy, cs, cs),
                        radiusX: 4.0 * s,
                        radiusY: 4.0 * s,
                    };
                    rt.FillRoundedRectangle(&rr as *const _, &brush);
                }
            }

            // 角标（右上"新/更"）+ 平台标记（v0.9.3：贴封面左上角，与右上徽章对称）
            if let Some(kind) = item.badge {
                self.draw_badge(rt, kind, cx + cs - BADGE_W * s, cy, s, &frame.palette);
            }
            if let Some(p) = item.platform {
                self.draw_platform_tag(rt, p, cx, cy, s);
            }

            // 标题 / 副标题
            let ty = cy + cs + 2.0 * s;
            self.draw_text(
                rt,
                &item.title,
                &self.text_fmt,
                cx,
                ty,
                cs,
                TITLE_H * s,
                if sel { frame.palette.sel_text } else { frame.palette.text },
            );
            if let Some(sub) = &item.subtitle {
                self.draw_text(
                    rt,
                    sub,
                    &self.small_fmt,
                    cx,
                    ty + TITLE_H * s,
                    cs,
                    SUB_H * s,
                    if sel { frame.palette.sel_text } else { frame.palette.sub_text },
                );
            }
        }
        unsafe {
            rt.PopAxisAlignedClip();
        }

        // 悬停提示（C# tileTip：图块/徽章悬停显示"FLiNG 有新版本 yyyy-MM-dd"；
        // 任何弹层打开时不显示，等价 C# tooltip 被弹窗遮挡的观感）。
        let overlays = frame.ctx_menu.is_some()
            || frame.tb_menu.is_some()
            || frame.fling.is_some()
            || frame.modal.is_some()
            || frame.input.is_some()
            || frame.progress.is_some()
            || frame.paths.is_some()
            || frame.list.is_some();
        if !overlays {
            if let Some((mx, my)) = frame.mouse {
                if mx >= rx / s && mx < (rx + rw) / s && my >= ry / s && my < (ry + rh) / s {
                    if let Some(i) = tile_index_at(rx / s, rw / s, mx, my, frame.scroll.right, frame.items.len()) {
                        if let Some(tip) = frame.items[i].tip.as_deref() {
                            self.draw_tooltip(&rt, tip, frame, s, rx, ry, rw, rh, mx, my);
                        }
                    }
                }
            }
        }
    }

    /// 深色 tooltip（C# MakeTileTip 555：ColPanel 底 + ColBorder 边框 + ColText 文字；
    /// 位置近似系统气泡：光标右下偏移，越界时翻转到左/上）。
    fn draw_tooltip(
        &self,
        rt: &ID2D1RenderTarget,
        tip: &str,
        frame: &FrameSnapshot,
        s: f32,
        rx: f32,
        ry: f32,
        rw: f32,
        rh: f32,
        mx: f32,
        my: f32,
    ) {
        let pal = &frame.palette;
        let w = est_text_w(tip, 12.0) + 16.0;
        let h = 24.0;
        let mut x = mx + 12.0;
        let mut y = my + 16.0;
        if x + w > rx / s + rw / s {
            x = mx - w - 6.0;
        }
        if y + h > ry / s + rh / s {
            y = my - h - 6.0;
        }
        self.fill_rect(rt, x * s, y * s, w * s, h * s, pal.panel);
        self.stroke_round(rt, x * s, y * s, w * s, h * s, 2.0 * s, pal.border);
        self.draw_text(rt, tip, &self.small_fmt, (x + 7.0) * s, (y + 4.0) * s, (w - 12.0) * s, 16.0 * s, pal.text);
    }

    /// 文件列表（C# lvFiles 800-873：表头 4 列 + 斑马行 + 选中 accent 竖条 + "新"pill）。
    fn draw_list(&mut self, rt: &ID2D1HwndRenderTarget, frame: &FrameSnapshot, s: f32, rx: f32, ry: f32, rw: f32, rh: f32) {
        let Some(lf) = frame.list.as_ref() else { return };
        let pal = &frame.palette;
        let cols = list_cols(rw / s);

        // 表头（ColRowAlt 底 + ColBorder 底线 + ColSubText 文字 x+6）
        let hh = FILE_HEADER_H * s;
        self.fill_rect(rt, rx, ry, rw, hh, pal.row_alt);
        self.fill_rect(rt, rx, ry + hh - 1.0, rw, 1.0, pal.border);
        let headers = ["名称", "修改时间", "大小", "游戏"];
        let mut cx = rx;
        for (i, t) in headers.iter().enumerate() {
            self.draw_text(
                rt,
                t,
                &self.small_fmt,
                cx + 6.0 * s,
                ry + (hh - 14.0 * s) / 2.0,
                cols.widths[i] * s - 8.0 * s,
                14.0 * s,
                pal.sub_text,
            );
            cx += cols.widths[i] * s;
        }

        // 数据行（裁剪 + 视口剔除）
        let top = ry + hh;
        unsafe {
            let clip = rect_f(rx, top, rw, ry + rh - top);
            rt.PushAxisAlignedClip(&clip as *const _, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        let scroll = frame.scroll.right * s;
        let row_h = FILE_ROW_H * s;
        let thumb = FILE_THUMB * s;
        for (i, row) in lf.rows.iter().enumerate() {
            let y = top + i as f32 * row_h - scroll;
            if y + row_h <= top || y >= ry + rh {
                continue;
            }
            let sel = lf.selected == Some(i);
            // 底色：选中 ColCardSel1；否则斑马（C# Index%2==0 → ColRow）
            let bg = if sel {
                pal.card_sel1
            } else if i % 2 == 0 {
                pal.row
            } else {
                pal.row_alt
            };
            self.fill_rect(rt, rx, y, rw, row_h, bg);
            if sel {
                self.fill_rect(rt, rx, y, 2.0 * s, row_h, pal.accent);
            }
            // 24px 缩略图（未安装置灰）
            let tx = rx + 4.0 * s;
            let ty = y + (row_h - thumb) / 2.0;
            if let Some(b) = self.cover_bitmap(rt, &row.game, row.cover.as_ref(), !row.installed, FILE_THUMB) {
                self.draw_bmp(rt, &b, tx, ty, thumb, thumb);
            }
            let fg = if sel { pal.sel_text } else { pal.row_text };
            // 名称列（图块右侧让位给"新"pill）
            let ntx = tx + thumb + 6.0 * s;
            let ncol_w = cols.widths[0] * s;
            let avail = ncol_w - (ntx - rx) - 40.0 * s;
            self.draw_text(
                rt,
                &self.truncate(&row.name, avail / s, 12.5),
                &self.text_fmt,
                ntx,
                y + (row_h - 18.0 * s) / 2.0,
                avail,
                18.0 * s,
                fg,
            );
            if row.latest {
                // 绿 pill 26×15 r7（C# 3941-3957）
                let pw = 26.0 * s;
                let ph = 15.0 * s;
                let px = rx + ncol_w - 8.0 * s - pw;
                let py = y + (row_h - ph) / 2.0;
                self.fill_round(rt, px, py, pw, ph, 7.0 * s, Color::rgb(0x30, 0xA4, 0x6C));
                self.draw_text_c(rt, "新", &self.pill_fmt, px, py, pw, ph, Color::rgb(0xFF, 0xFF, 0xFF));
            }
            // 修改时间 / 大小 / 游戏
            let mut cx = rx + ncol_w;
            for (j, text) in [&row.modified, &row.size, &row.game].iter().enumerate() {
                let cw = cols.widths[j + 1] * s;
                self.draw_text(
                    rt,
                    &self.truncate(text, cw / s - 12.0, 12.5),
                    &self.text_fmt,
                    cx + 6.0 * s,
                    y + (row_h - 18.0 * s) / 2.0,
                    cw - 12.0 * s,
                    18.0 * s,
                    fg,
                );
                cx += cw;
            }
        }
        unsafe {
            rt.PopAxisAlignedClip();
        }
    }

    // ---- 左面板游戏列表（C# GameListBox 4107+，ItemHeight=58 owner-draw） ----

    fn draw_left(
        &mut self,
        rt: &ID2D1HwndRenderTarget,
        lf: &LeftFrame,
        s: f32,
        top: f32,
        client_h: f32,
    ) {
        let pal = self.frame.palette;
        let region_b = (client_h - STATUS_H) * s;
        // 面板底 + 标题条（accent 竖条 + 粗体标题）
        self.fill_rect(rt, 0.0, top, LEFT_W * s, region_b - top, pal.panel);
        self.fill_rect(rt, 10.0 * s, top + 10.0 * s, 4.0 * s, 14.0 * s, pal.accent);
        self.draw_text(
            rt,
            &lf.header,
            &self.bold_fmt,
            20.0 * s,
            top + 8.0 * s,
            LEFT_W * s - 24.0 * s,
            18.0 * s,
            pal.text,
        );

        let list_top = top + GAME_HEADER_H * s;
        unsafe {
            let clip = rect_f(0.0, list_top, LEFT_W * s, region_b - list_top);
            rt.PushAxisAlignedClip(&clip as *const _, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        let scroll = self.frame.scroll.left * s;
        let item_h = GAME_ITEM_H * s;
        for (i, item) in lf.items.iter().enumerate() {
            let y = list_top + i as f32 * item_h - scroll;
            if y + item_h <= list_top || y >= region_b {
                continue;
            }
            let sel = lf.selected == Some(i);
            if sel {
                // 选中：CardSel1→Sel2 渐变近似为 CardSel1 + 左 3px accent
                self.fill_rect(rt, 0.0, y, LEFT_W * s, item_h, pal.card_sel1);
                self.fill_rect(rt, 0.0, y, 3.0 * s, item_h, pal.accent);
            } else {
                // 悬停高亮（C# GameListBox hoverIndex → ColCardHover；选中项不悬停）
                let hov = hovered(self.frame.mouse, 0.0, y / s, LEFT_W, GAME_ITEM_H);
                let bg = if hov { pal.card_hover } else { pal.card };
                self.fill_rect(rt, 0.0, y, LEFT_W * s, item_h, bg);
            }

            // 缩略图 42×42（全部游戏 → 蓝紫四格图标；未安装置灰）
            let tx = 12.0 * s;
            let ty = y + 8.0 * s;
            let ts = 42.0 * s;
            if item.is_all {
                self.draw_all_games_icon(rt, tx, ty, ts);
            } else if let Some(b) = self.cover_bitmap(rt, &item.title, item.cover.as_ref(), !item.installed, 42.0) {
                self.draw_bmp(rt, &b, tx, ty, ts, ts);
            }

            // 文本区
            let txx = tx + ts + 8.0 * s;
            let right_limit = LEFT_W * s - 10.0 * s;
            let c1 = if sel {
                pal.sel_text
            } else if !item.installed {
                Color::rgb(150, 150, 150)
            } else {
                pal.text
            };
            let c2 = if sel {
                pal.sel_text
            } else if !item.installed {
                Color::rgb(165, 165, 165)
            } else {
                pal.sub_text
            };

            // 计数（右对齐 subFont）；v0.9.20 "全部游戏"行前缀已安装数
            // v0.9.21：纯数字 "X/总"，不带汉字前缀
            let cnt = match item.installed_count {
                Some(inst) => format!("({inst}/{})", item.count),
                None => format!("({})", item.count),
            };
            let cnt_w = self.text_width(&cnt, 10.5) * s;
            self.draw_text(
                rt,
                &cnt,
                &self.small_fmt,
                right_limit - cnt_w,
                y + (item_h - 14.0 * s) / 2.0,
                cnt_w,
                14.0 * s,
                c2,
            );

            // 标记 pill（计数左侧）。v0.9.14：只显示"新增"（下载到新修改器，
            // 绿色，与文件"新"pill 呼应）；"入库"标记不再显示（数据仍照常记录，
            // 与 C# marks 文件保持兼容）。
            let mut avail = right_limit - cnt_w - txx - 6.0 * s;
            if let Some((true, mmdd)) = &item.mark {
                let label = format!("新增 {mmdd}");
                let pw = (self.text_width(&label, 10.5) + 14.0) * s;
                let ph = 17.0 * s;
                let px = right_limit - cnt_w - 8.0 * s - pw;
                let py = y + 9.0 * s;
                self.fill_round(rt, px, py, pw, ph, 8.0 * s, Color::rgb(0x30, 0xA4, 0x6C));
                self.draw_text_c(rt, &label, &self.pill_fmt, px, py, pw, ph, Color::rgb(0xFF, 0xFF, 0xFF));
                avail -= pw + 8.0 * s;
            }

            // 行 1：中文名（无则英文名）粗体；行 2：英文名（右侧让位胶囊）
            // v0.9.16：FLiNG 有新版本 → 行 2 右侧红胶囊"有新版本 MM-DD"，
            // 替代平台标记（C# 4275-4294：已有更新徽章时不重复画平台标记；
            // 4264-4265：空间不足放弃徽章）。与图块"更"角标同条件，两侧同步。
            let mut avail2 = avail;
            let mut pill_drawn = false;
            if let Some(d) = &item.fling {
                let label = format!("有新版本 {d}");
                let pw = (self.text_width(&label, 10.5) + 14.0) * s;
                let ph = 17.0 * s;
                let py = y + 28.0 * s;
                let px = right_limit - cnt_w - 8.0 * s - pw;
                if px - txx >= 30.0 * s {
                    self.fill_round(rt, px, py, pw, ph, 8.0 * s, pal.badge);
                    self.draw_text_c(rt, &label, &self.pill_fmt, px, py, pw, ph, Color::rgb(0xFF, 0xFF, 0xFF));
                    avail2 = (px - 6.0 * s).max(txx);
                    avail2 -= txx;
                    pill_drawn = true;
                }
            }
            if !pill_drawn {
                if let Some(p) = item.platform {
                    let tw = self.platform_tag_w(p, s);
                    self.draw_platform_tag(rt, p, right_limit - cnt_w - 8.0 * s - tw, y + 28.0 * s, s);
                    avail2 = (right_limit - cnt_w - 8.0 * s - tw - 6.0 * s).max(txx);
                    avail2 -= txx;
                }
            }
            self.draw_text(
                rt,
                &self.truncate(item.cn.as_deref().unwrap_or(&item.title), avail / s, 13.5),
                &self.bold_fmt,
                txx,
                y + 8.0 * s,
                avail,
                18.0 * s,
                c1,
            );
            if item.cn.is_some() {
                self.draw_text(
                    rt,
                    &self.truncate(&item.title, avail2 / s, 10.5),
                    &self.small_fmt,
                    txx,
                    y + 29.0 * s,
                    avail2,
                    14.0 * s,
                    c2,
                );
            }
        }
        unsafe {
            rt.PopAxisAlignedClip();
        }
    }

    /// 自绘垂直滚动条（C# DarkVScroll.OnPaint：Clear(ColTrough) + FillRectangle(thumb)）。
    /// x/y/w/h 为物理像素；geom 为逻辑像素几何（layout::sb_geom）。
    fn draw_sb(
        &self,
        rt: &ID2D1HwndRenderTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        geom: Option<SbGeom>,
        dragging: bool,
        s: f32,
        pal: Palette,
    ) {
        let Some(g) = geom else { return };
        self.fill_rect(rt, x, y, w, h, pal.scroll_trough);
        let c = if dragging { pal.scroll_thumb_hi } else { pal.scroll_thumb };
        // C# ThumbRect：x+2、宽 Width-4
        self.fill_rect(rt, x + 2.0 * s, y + g.thumb_y * s, w - 4.0 * s, g.thumb_len * s, c);
    }

    /// C# DrawAllGamesIcon 1707：蓝→紫圆角矩形 + 4 个小方块（渐变近似为纯色底）。
    fn draw_all_games_icon(&self, rt: &ID2D1HwndRenderTarget, x: f32, y: f32, w: f32) {
        self.fill_round(rt, x, y, w, w, w / 7.0, Color::rgb(0x3B, 0x82, 0xF6));
        let m = w / 5.0;
        let gap = (w / 14.0).max(2.0);
        let cell = (w - 2.0 * m - gap) / 2.0;
        let cells = [
            Color::rgb(0xFF, 0xFF, 0xFF),
            Color::rgb(0xFF, 0xD6, 0x4F),
            Color::rgb(0x4D, 0xD0, 0xE1),
            Color::rgb(0xA5, 0xD6, 0xA7),
        ];
        let r = (cell / 4.0).max(1.0);
        for (i, c) in cells.iter().enumerate() {
            let cx = x + m + (i as f32 % 2.0) * (cell + gap);
            let cy = y + m + (i as f32 / 2.0) * (cell + gap);
            self.fill_round(rt, cx, cy, cell, cell, r, *c);
        }
    }

    // ---- 右侧工具栏（C# rightTop 741-772） ----

    fn draw_rightbar(&self, rt: &ID2D1HwndRenderTarget, rb: &RightBarFrame, s: f32, client_w: f32) {
        let pal = self.frame.palette;
        let lay = RightBarLayout::compute(rb.tiles, RIGHT_X, TOOLBAR_H);
        let x0 = RIGHT_X * s;
        let y0 = TOOLBAR_H * s;
        // 条带底（ColTop1→Top2 渐变取 top1 纯色）+ 底线
        self.fill_rect(rt, x0, y0, client_w - x0, RIGHTBAR_H * s, pal.top1);
        self.fill_rect(rt, x0, y0 + RIGHTBAR_H * s - 1.0, client_w - x0, 1.0, pal.border);

        // 运行（accent，图块视图隐藏；悬停 C# primary MouseOver #2B9BFF）
        if let Some(r) = lay.run {
            let bg = if hovered(self.frame.mouse, r.x, r.y, r.w, r.h) {
                // Strata 风格 hover：accent 提亮一档
                Color::rgb(0x5B, 0x9B, 0xFA)
            } else {
                pal.accent
            };
            self.fill_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 4.0 * s, bg);
            self.draw_text_c(rt, "运行", &self.center_fmt, r.x * s, r.y * s, r.w * s, r.h * s, Color::rgb(0xFF, 0xFF, 0xFF));
        }
        // 打开修改器文件夹（悬停 ColBtnHover）
        let r = lay.open_dir;
        let bg = if hovered(self.frame.mouse, r.x, r.y, r.w, r.h) { pal.btn_hover } else { pal.btn_bg };
        self.fill_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 4.0 * s, bg);
        self.stroke_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 4.0 * s, pal.btn_border);
        self.draw_text_c(rt, "打开修改器文件夹", &self.center_fmt, r.x * s, r.y * s, r.w * s, r.h * s, pal.text);
        // 排序标签 + 下拉
        self.draw_text(
            rt,
            "排序",
            &self.small_fmt,
            lay.sort_label.x * s,
            lay.sort_label.y * s,
            lay.sort_label.w * s,
            lay.sort_label.h * s,
            pal.sub_text,
        );
        let c = lay.sort_combo;
        self.fill_round(rt, c.x * s, c.y * s, c.w * s, c.h * s, 4.0 * s, pal.input_bg);
        self.stroke_round(rt, c.x * s, c.y * s, c.w * s, c.h * s, 4.0 * s, pal.btn_border);
        self.draw_text(
            rt,
            SORT_OPTIONS[rb.sort_idx.min(SORT_OPTIONS.len() - 1)],
            &self.small_fmt,
            (c.x + 8.0) * s,
            (c.y + (c.h - 16.0) / 2.0) * s,
            (c.w - 24.0) * s,
            16.0 * s,
            pal.text,
        );
        self.draw_text(
            rt,
            "▾",
            &self.small_fmt,
            (c.x + c.w - 18.0) * s,
            (c.y + (c.h - 16.0) / 2.0) * s,
            16.0 * s,
            16.0 * s,
            pal.sub_text,
        );

        // "以管理员运行"复选框（C# chkAdmin 666/3891；仅文件列表视图）
        if let Some(a) = lay.admin_check {
            let bs = 14.0;
            let by = a.y + (a.h - bs) / 2.0;
            let box_bg = if rb.admin { pal.accent } else { pal.input_bg };
            self.fill_round(rt, a.x * s, by * s, bs * s, bs * s, 3.0 * s, box_bg);
            self.stroke_round(rt, a.x * s, by * s, bs * s, bs * s, 3.0 * s, pal.btn_border);
            if rb.admin {
                self.draw_text_c(rt, "✓", &self.small_fmt, a.x * s, by * s, bs * s, bs * s, Color::rgb(0xFF, 0xFF, 0xFF));
            }
            self.draw_text(
                rt,
                "以管理员运行",
                &self.text_fmt,
                (a.x + bs + 6.0) * s,
                (a.y + (a.h - 16.0) / 2.0) * s,
                (a.w - bs - 6.0) * s,
                16.0 * s,
                pal.text,
            );
        }

        // 排序下拉弹层（盖在内容之上）
        if rb.sort_open {
            for (i, r) in lay.sort_items.iter().enumerate() {
                // C# DarkCombo：选中 ColHoverBg；非选中悬停同色高亮
                let hov = hovered(self.frame.mouse, r.x, r.y, r.w, r.h);
                let bg = if i == rb.sort_idx || hov { pal.card_hover } else { pal.panel };
                self.fill_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 2.0 * s, bg);
                self.draw_text(
                    rt,
                    SORT_OPTIONS[i],
                    &self.small_fmt,
                    (r.x + 8.0) * s,
                    (r.y + (r.h - 16.0) / 2.0) * s,
                    (r.w - 12.0) * s,
                    16.0 * s,
                    if i == rb.sort_idx { pal.sel_text } else { pal.text },
                );
            }
            let ir = lay.sort_items[0];
            let n = lay.sort_items.len() as f32;
            self.stroke_round(rt, ir.x * s, ir.y * s, ir.w * s, n * ir.h * s, 2.0 * s, pal.btn_border);
        }
    }

    // ---- 底部状态栏（C# 884-898：高 28、顶线 ColBorder、文字 x=12 ColSubText） ----

    fn draw_status(&self, rt: &ID2D1HwndRenderTarget, text: &str, s: f32, client_h: f32) {
        let pal = self.frame.palette;
        let y = (client_h - STATUS_H) * s;
        self.fill_rect(rt, 0.0, y, self.width as f32, STATUS_H * s, pal.bg);
        self.fill_rect(rt, 0.0, y, self.width as f32, 1.0, pal.border);
        self.draw_text(
            rt,
            text,
            &self.small_fmt,
            12.0 * s,
            y + (STATUS_H * s - 14.0 * s) / 2.0,
            self.width as f32 - 24.0 * s,
            14.0 * s,
            pal.sub_text,
        );
    }

    // ---- 顶部工具栏（对齐 C# 620-666 控件位置，坐标逻辑像素 × s） ----

    /// 矩形填充（区域底色/分隔线）。
    fn fill_rect(&self, rt: &ID2D1RenderTarget, x: f32, y: f32, w: f32, h: f32, c: Color) {
        unsafe {
            let brush = rt
                .CreateSolidColorBrush(&color_f(c) as *const _, None)
                .expect("brush");
            rt.FillRectangle(&rect_f(x, y, w, h) as *const _, &brush);
        }
    }

    /// 位图绘制（封面缩略图统一入口）。
    fn draw_bmp(&self, rt: &ID2D1HwndRenderTarget, b: &ID2D1Bitmap, x: f32, y: f32, w: f32, h: f32) {
        unsafe {
            rt.DrawBitmap(
                b,
                Some(&rect_f(x, y, w, h) as *const _),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }

    /// 居中绘制（用指定格式：center_fmt 常规 / pill_fmt 粗体）。
    fn draw_text_c(
        &self,
        rt: &ID2D1RenderTarget,
        text: &str,
        fmt: &IDWriteTextFormat,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        c: Color,
    ) {
        if text.is_empty() {
            return;
        }
        let u16s: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let brush = rt
                .CreateSolidColorBrush(&color_f(c) as *const _, None)
                .expect("brush");
            rt.DrawText(
                &u16s,
                fmt,
                &rect_f(x, y, w, h) as *const _,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// 单行截断：超宽时缩到最长可容纳前缀并加"…"（列表列宽有限，D2D 默认会折行）。
    /// v0.9.27：二分查找代替逐字符弹出（测量改为真实宽度后单次成本升高）。
    fn truncate(&self, text: &str, max_w: f32, font_px: f32) -> String {
        if self.text_width(text, font_px) <= max_w {
            return text.to_string();
        }
        let ell = self.text_width("…", font_px);
        let n = text.chars().count();
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            let prefix: String = text.chars().take(mid).collect();
            if self.text_width(&prefix, font_px) + ell <= max_w {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        if lo == 0 {
            String::new()
        } else {
            let mut s: String = text.chars().take(lo).collect();
            s.push('…');
            s
        }
    }

    /// v0.9.27：改用 IDWriteTextLayout + GetMetrics 真实测量（此前 0.55em 估算
    /// 使搜索框光标系统性画在文本末尾右侧，视觉上像粘贴内容尾部多了一个空格）。
    /// 返回 DIP 宽度（与绘制坐标同单位，调用方乘 s 得设备像素）。
    fn text_width(&self, text: &str, font_px: f32) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let u16s: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let fmt = self.dw.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font_px,
                w!("zh-cn"),
            );
            if let Ok(fmt) = fmt {
                if let Ok(layout) = self.dw.CreateTextLayout(&u16s, &fmt, 100000.0, 1000.0) {
                    let mut m = std::mem::zeroed::<DWRITE_TEXT_METRICS>();
                    if layout.GetMetrics(&mut m).is_ok() {
                        return m.widthIncludingTrailingWhitespace;
                    }
                }
            }
        }
        self.text_width_fallback(text, font_px)
    }

    /// 兜底估算：CJK 记 1em，ASCII 记 0.55em（测量失败时退化用）。
    fn text_width_fallback(&self, text: &str, font_px: f32) -> f32 {
        text.chars()
            .map(|c| if (c as u32) < 0x80 { 0.55 * font_px } else { font_px })
            .sum()
    }

    fn draw_toolbar(&self, rt: &ID2D1HwndRenderTarget, tb: &ToolbarFrame, s: f32) {
        let pal = self.frame.palette;
        let w_dev = self.width as f32;
        let bar_h = TOOLBAR_H * s;
        let client_w = w_dev / s;
        let lay = ToolbarLayout::compute(client_w);

        // 条带底（C# 顶部面板 top1→top2 渐变取 top1 纯色）+ 底边线
        unsafe {
            let brush = rt
                .CreateSolidColorBrush(&color_f(pal.top1) as *const _, None)
                .expect("brush");
            rt.FillRectangle(&rect_f(0.0, 0.0, w_dev, bar_h) as *const _, &brush);
            let brush = rt
                .CreateSolidColorBrush(&color_f(pal.border) as *const _, None)
                .expect("brush");
            rt.FillRectangle(&rect_f(0.0, bar_h - 1.0, w_dev, 1.0) as *const _, &brush);
        }

        // 标签：搜索(14,18) 时间(248,18)
        self.draw_text(rt, "搜索", &self.small_fmt, 14.0 * s, (bar_h - 16.0 * s) / 2.0, 34.0 * s, 16.0 * s, pal.sub_text);
        self.draw_text(rt, "时间", &self.small_fmt, 248.0 * s, (bar_h - 16.0 * s) / 2.0, 34.0 * s, 16.0 * s, pal.sub_text);

        // 搜索框
        let sb = lay.search_box;
        self.fill_round(rt, sb.x * s, sb.y * s, sb.w * s, sb.h * s, 4.0 * s, pal.input_bg);
        self.stroke_round(rt, sb.x * s, sb.y * s, sb.w * s, sb.h * s, 4.0 * s, pal.btn_border);
        let text_y = (sb.y + (sb.h - 16.0) / 2.0) * s;
        self.draw_text(rt, &tb.query, &self.small_fmt, (sb.x + 8.0) * s, text_y, (sb.w - 32.0) * s, 16.0 * s, pal.text);
        // 输入光标（聚焦 + 闪烁相位）；v0.9.27 字号与 small_fmt(10.5) 对齐
        if tb.focus_search && tb.caret_on {
            let tw = self.text_width(&tb.query, 10.5) * s;
            let cx = (sb.x + 8.0) * s + tw;
            unsafe {
                let brush = rt
                    .CreateSolidColorBrush(&color_f(pal.text) as *const _, None)
                    .expect("brush");
                rt.FillRectangle(&rect_f(cx + 1.0, text_y, 1.0, 16.0 * s) as *const _, &brush);
            }
        }
        // ✕ 清除（有内容才显示，C# 630）
        if !tb.query.is_empty() {
            let cb = lay.clear_btn;
            self.draw_text_c(rt, "✕", &self.center_fmt, cb.x * s, cb.y * s, cb.w * s, cb.h * s, pal.sub_text);
        }

        // 时间下拉
        let dc = lay.date_combo;
        self.fill_round(rt, dc.x * s, dc.y * s, dc.w * s, dc.h * s, 4.0 * s, pal.btn_bg);
        self.stroke_round(rt, dc.x * s, dc.y * s, dc.w * s, dc.h * s, 4.0 * s, pal.btn_border);
        self.draw_text(
            rt,
            DATE_OPTIONS[tb.date_idx.min(DATE_OPTIONS.len() - 1)],
            &self.small_fmt,
            (dc.x + 8.0) * s,
            (dc.y + (dc.h - 16.0) / 2.0) * s,
            (dc.w - 24.0) * s,
            16.0 * s,
            pal.text,
        );
        self.draw_text(rt, "▾", &self.small_fmt, (dc.x + dc.w - 18.0) * s, (dc.y + (dc.h - 16.0) / 2.0) * s, 16.0 * s, 16.0 * s, pal.sub_text);

        // 按钮（窄窗口自动隐藏；悬停 ColBtnHover，对齐 C# MouseOverBackColor）
        if let Some(r) = lay.refresh {
            let bg = if hovered(self.frame.mouse, r.x, r.y, r.w, r.h) { pal.btn_hover } else { pal.btn_bg };
            self.fill_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 4.0 * s, bg);
            self.stroke_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 4.0 * s, pal.btn_border);
            self.draw_text_c(rt, "刷新", &self.center_fmt, r.x * s, r.y * s, r.w * s, r.h * s, pal.text);
        }
        if let Some(r) = lay.dir_select {
            let bg = if hovered(self.frame.mouse, r.x, r.y, r.w, r.h) { pal.btn_hover } else { pal.btn_bg };
            self.fill_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 4.0 * s, bg);
            self.stroke_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 4.0 * s, pal.btn_border);
            self.draw_text_c(rt, "目录选择", &self.center_fmt, r.x * s, r.y * s, r.w * s, r.h * s, pal.text);
        }
        // 游戏修改器更新（C# 655：primary=true，蓝色胶囊 MakeButton 1160-1176）
        if let Some(r) = lay.update {
            let hov = hovered(self.frame.mouse, r.x, r.y, r.w, r.h);
            let bg = if hov { PRIMARY_HOVER } else { PRIMARY };
            self.fill_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 4.0 * s, bg);
            self.draw_text_c(rt, "游戏修改器更新", &self.center_fmt, r.x * s, r.y * s, r.w * s, r.h * s, pal.sel_text);
        }
        // 获取游戏封面（C# 659）
        if let Some(r) = lay.cover {
            let bg = if hovered(self.frame.mouse, r.x, r.y, r.w, r.h) { pal.btn_hover } else { pal.btn_bg };
            self.fill_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 4.0 * s, bg);
            self.stroke_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 4.0 * s, pal.btn_border);
            self.draw_text_c(rt, "获取游戏封面", &self.center_fmt, r.x * s, r.y * s, r.w * s, r.h * s, pal.text);
        }
        if let Some(r) = lay.fling {
            let bg = if hovered(self.frame.mouse, r.x, r.y, r.w, r.h) { pal.btn_hover } else { pal.btn_bg };
            self.fill_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 4.0 * s, bg);
            self.stroke_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 4.0 * s, pal.btn_border);
            self.draw_text_c(rt, "FLiNG主页", &self.center_fmt, r.x * s, r.y * s, r.w * s, r.h * s, pal.text);
        }

        // 时间下拉弹层（盖在内容上）
        if tb.date_open {
            for (i, r) in lay.date_items.iter().enumerate() {
                // C# DarkCombo：选中 ColHoverBg；非选中悬停同色高亮
                let hov = hovered(self.frame.mouse, r.x, r.y, r.w, r.h);
                let bg = if i == tb.date_idx || hov { pal.card_hover } else { pal.panel };
                self.fill_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 2.0 * s, bg);
                self.draw_text(
                    rt,
                    DATE_OPTIONS[i],
                    &self.small_fmt,
                    (r.x + 8.0) * s,
                    (r.y + (r.h - 16.0) / 2.0) * s,
                    (r.w - 12.0) * s,
                    16.0 * s,
                    if i == tb.date_idx { pal.sel_text } else { pal.text },
                );
            }
            // 弹层整体描边
            let n = lay.date_items.len() as f32;
            let ir = lay.date_items[0];
            self.stroke_round(rt, ir.x * s, ir.y * s, ir.w * s, n * ir.h * s, 2.0 * s, pal.btn_border);
        }
    }

    /// 窗口按钮（v0.9.0 自绘 chrome）：右上三枚 46×TOOLBAR_H，最小化/最大化(还原)/关闭。
    /// 悬停态按光标实时位置计算（按钮属平台层关注点，不走 app 快照）；
    /// 点击处理在 window.rs 的 WM_LBUTTONDOWN（与本函数共用 winbtn_hit 几何）。
    fn draw_winbtns(&self, rt: &ID2D1HwndRenderTarget, s: f32) {
        let pal = self.frame.palette;
        let w_dev = self.width as f32;
        let bar_h = TOOLBAR_H * s;
        let cw = w_dev / s;
        let (mx, my, zoomed) = unsafe {
            // 光标 → 客户区逻辑坐标（windows 0.58 无 ScreenToClient，用窗口矩形换算）
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let mut wr = RECT::default();
            let _ = GetWindowRect(self.hwnd, &mut wr);
            (
                (pt.x - wr.left) as f32 / s,
                (pt.y - wr.top) as f32 / s,
                IsZoomed(self.hwnd).as_bool(),
            )
        };
        for kind in 0u8..3 {
            let bx = cw - (3.0 - kind as f32) * WINBTN_W;
            let hov = (0.0..TOOLBAR_H).contains(&my) && mx >= bx && mx < bx + WINBTN_W;
            let bg = if kind == 2 {
                if hov {
                    CLOSE_HOVER
                } else {
                    pal.top1
                }
            } else if hov {
                pal.card_hover
            } else {
                pal.top1
            };
            self.fill_rect(rt, bx * s, 0.0, WINBTN_W * s, bar_h, bg);
            let gc = if kind == 2 && hov { Color(0xFF, 0xFF, 0xFF) } else { pal.text };
            let cx = (bx + WINBTN_W / 2.0) * s;
            let cy = bar_h / 2.0;
            match kind {
                0 => {
                    // 最小化：短横线
                    self.fill_rect(rt, cx - 5.0 * s, cy - 0.75 * s, 10.0 * s, 1.5 * s, gc);
                }
                1 => {
                    if zoomed {
                        // 还原：两个错叠方框（前框用按钮底色遮后框）
                        self.stroke_round(rt, cx - 1.5 * s, cy - 5.0 * s, 7.0 * s, 7.0 * s, 1.0, gc);
                        self.fill_rect(rt, cx - 5.0 * s, cy - 1.5 * s, 7.0 * s, 7.0 * s, bg);
                        self.stroke_round(rt, cx - 5.0 * s, cy - 1.5 * s, 7.0 * s, 7.0 * s, 1.0, gc);
                    } else {
                        // 最大化：方框
                        self.stroke_round(rt, cx - 5.0 * s, cy - 4.5 * s, 10.0 * s, 9.0 * s, 1.0, gc);
                    }
                }
                _ => {
                    // 关闭：✕（与搜索框清除按钮同字形）
                    self.draw_text_c(rt, "✕", &self.center_fmt, bx * s, 0.0, WINBTN_W * s, bar_h, gc);
                }
            }
        }
    }

    // ---- 右键菜单（C# AttachGameMenu 1183：ColInputBg 底/ColText 字/DarkMenuColorTable） ----

    fn draw_ctx_menu(
        &self,
        rt: &ID2D1RenderTarget,
        m: &CtxMenuFrame,
        s: f32,
        client_w: f32,
        client_h: f32,
        mouse: Option<(f32, f32)>,
    ) {
        use crate::win::layout::{menu_layout, MENU_PAD_X};
        let pal = self.frame.palette;
        let lay = menu_layout(&m.items, client_w, client_h, m.x, m.y);
        // 底 + 边框（1 逻辑像素描边四边）
        self.fill_rect(rt, lay.x * s, lay.y * s, lay.w * s, lay.h * s, pal.input_bg);
        self.fill_rect(rt, lay.x * s, lay.y * s, lay.w * s, s, pal.border);
        self.fill_rect(rt, lay.x * s, (lay.y + lay.h - 1.0) * s, lay.w * s, s, pal.border);
        self.fill_rect(rt, lay.x * s, lay.y * s, s, lay.h * s, pal.border);
        self.fill_rect(rt, (lay.x + lay.w - 1.0) * s, lay.y * s, s, lay.h * s, pal.border);
        for (i, row) in lay.rows.iter().enumerate() {
            let r = &row.rect;
            if row.sep {
                // 分隔条：居中 1px 线（左右缩进 8）
                self.fill_rect(
                    rt,
                    (r.x + 8.0) * s,
                    (r.y + r.h / 2.0 - 0.5) * s,
                    (r.w - 16.0) * s,
                    1.0,
                    pal.border,
                );
                continue;
            }
            // 悬停高亮（DarkMenuColorTable：ColHoverBg）
            if hovered(mouse, r.x, r.y, r.w, r.h) {
                self.fill_rect(rt, r.x * s, r.y * s, r.w * s, r.h * s, pal.hover_bg);
            }
            self.draw_text(
                rt,
                &m.items[i].0,
                &self.text_fmt,
                (r.x + MENU_PAD_X) * s,
                (r.y + (r.h - 16.0) / 2.0) * s,
                (r.w - MENU_PAD_X - 8.0) * s,
                16.0 * s,
                pal.text,
            );
        }
    }

    // ---- DarkMsg 模态框（C# DarkMsgForm 4460；窗口内 overlay，几何严格对齐） ----

    fn draw_modal(
        &self,
        rt: &ID2D1RenderTarget,
        m: &ModalFrame,
        s: f32,
        client_w: f32,
        client_h: f32,
        mouse: Option<(f32, f32)>,
    ) {
        use crate::win::layout::{modal_layout, MODAL_TITLE_H};
        let pal = self.frame.palette;
        let lay = modal_layout(&m.text, m.yes_no, client_w, client_h);
        // 底（ColBg）+ 1px 边框（偏差：C# 无边框独立窗口，overlay 加边框区分层次）
        self.fill_rect(rt, lay.x * s, lay.y * s, lay.cw * s, lay.ch * s, pal.bg);
        self.fill_rect(rt, lay.x * s, lay.y * s, lay.cw * s, s, pal.border);
        self.fill_rect(rt, lay.x * s, (lay.y + lay.ch - 1.0) * s, lay.cw * s, s, pal.border);
        self.fill_rect(rt, lay.x * s, lay.y * s, s, lay.ch * s, pal.border);
        self.fill_rect(rt, (lay.x + lay.cw - 1.0) * s, lay.y * s, s, lay.ch * s, pal.border);
        // 标题栏（C# DarkWin.AddTitleBar：高 32、固定 #17171C）
        self.fill_rect(rt, lay.x * s, lay.y * s, lay.cw * s, MODAL_TITLE_H * s, Color(0x17, 0x17, 0x1C));
        self.draw_text(
            rt,
            &m.caption,
            &self.text_fmt,
            (lay.x + 10.0) * s,
            (lay.y + 8.0) * s,
            (lay.cw - 56.0) * s,
            16.0 * s,
            pal.text,
        );
        // ✕ 关闭钮（30×24，右上 4px；悬停高亮）
        let c = lay.close;
        if hovered(mouse, c.x, c.y, c.w, c.h) {
            self.fill_round(rt, c.x * s, c.y * s, c.w * s, c.h * s, 3.0 * s, pal.hover_bg);
        }
        self.draw_text_c(rt, "✕", &self.center_fmt, c.x * s, (c.y + 4.0) * s, c.w * s, 16.0 * s, pal.text);
        // 图标（C# DrawIcon 4606：body(20,22) 32×32 → 屏幕 (20,54)）
        let ic = lay.icon;
        unsafe {
            if m.warn {
                // 警告：橙色三角形 + "!"（Bottom|HCenter）
                let brush = rt
                    .CreateSolidColorBrush(&color_f(Color(0xE8, 0xA3, 0x3D)) as *const _, None)
                    .expect("brush");
                if let Ok(pg) = self.factory.CreatePathGeometry() {
                    if let Ok(sink) = pg.Open() {
                        let p = |x: f32, y: f32| D2D_POINT_2F { x: (ic.x + x) * s, y: (ic.y + y) * s };
                        sink.BeginFigure(p(16.0, 0.0), D2D1_FIGURE_BEGIN_FILLED);
                        sink.AddLines(&[p(32.0, 32.0), p(0.0, 32.0)]);
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        let _ = sink.Close();
                    }
                    let geo: &ID2D1Geometry = &pg;
                    let _ = rt.FillGeometry(geo, &brush, Option::<&ID2D1Brush>::None);
                }
                self.draw_text_c(rt, "!", &self.bang_fmt, ic.x * s, (ic.y + 12.0) * s, 32.0 * s, 18.0 * s, Color(0x1E, 0x1E, 0x23));
            } else {
                // 信息：ColAccent 圆 + Georgia 斜体 "i"（VerticalCenter|HCenter）
                let brush = rt
                    .CreateSolidColorBrush(&color_f(pal.accent) as *const _, None)
                    .expect("brush");
                let ell = D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: (ic.x + 16.0) * s,
                        y: (ic.y + 16.0) * s,
                    },
                    radiusX: 16.0 * s,
                    radiusY: 16.0 * s,
                };
                rt.FillEllipse(&ell as *const _, &brush);
                self.draw_text_c(rt, "i", &self.georgia_fmt, ic.x * s, (ic.y + 6.0) * s, 32.0 * s, 22.0 * s, Color(0xFF, 0xFF, 0xFF));
            }
        }
        // 正文（13px，自动折行 420）
        self.draw_text(
            rt,
            &m.text,
            &self.body_fmt,
            lay.text.x * s,
            lay.text.y * s,
            lay.text.w * s,
            lay.text.h * s + 20.0 * s,
            pal.text,
        );
        // 按钮（btns[0] = 主：确定/是；btns[1] = 否）
        let labels = [if m.yes_no { "是" } else { "确定" }, "否"];
        for (i, b) in lay.btns.iter().enumerate() {
            let hov = hovered(mouse, b.x, b.y, b.w, b.h);
            let (bg, bd, fg) = if i == 0 {
                (
                    if hov { Color(0x2B, 0x9B, 0xFF) } else { pal.accent },
                    pal.accent,
                    Color(0xFF, 0xFF, 0xFF),
                )
            } else {
                (
                    if hov { pal.btn_hover } else { pal.btn_bg },
                    pal.btn_border,
                    pal.text,
                )
            };
            self.fill_round(rt, b.x * s, b.y * s, b.w * s, b.h * s, 4.0 * s, bg);
            self.stroke_round(rt, b.x * s, b.y * s, b.w * s, b.h * s, 4.0 * s, bd);
            self.draw_text_c(rt, labels[i], &self.center_fmt, b.x * s, (b.y + 7.0) * s, b.w * s, 16.0 * s, fg);
        }
    }

    // ---- 共用 overlay 外壳：底 + 边框 + 标题栏 + ✕（DarkWin.AddTitleBar 等价） ----

    fn draw_overlay_chrome(
        &self,
        rt: &ID2D1RenderTarget,
        caption: &str,
        x: f32,
        y: f32,
        cw: f32,
        ch: f32,
        close: Rect,
        s: f32,
        mouse: Option<(f32, f32)>,
    ) {
        use crate::win::layout::MODAL_TITLE_H;
        let pal = self.frame.palette;
        self.fill_rect(rt, x * s, y * s, cw * s, ch * s, pal.bg);
        self.fill_rect(rt, x * s, y * s, cw * s, s, pal.border);
        self.fill_rect(rt, x * s, (y + ch - 1.0) * s, cw * s, s, pal.border);
        self.fill_rect(rt, x * s, y * s, s, ch * s, pal.border);
        self.fill_rect(rt, (x + cw - 1.0) * s, y * s, s, ch * s, pal.border);
        // 标题栏（C# AddTitleBar：高 32、固定 #17171C、9.5pt）
        self.fill_rect(rt, x * s, y * s, cw * s, MODAL_TITLE_H * s, Color(0x17, 0x17, 0x1C));
        self.draw_text(
            rt,
            caption,
            &self.text_fmt,
            (x + 10.0) * s,
            (y + 8.0) * s,
            (cw - 56.0) * s,
            16.0 * s,
            pal.text,
        );
        if hovered(mouse, close.x, close.y, close.w, close.h) {
            self.fill_round(rt, close.x * s, close.y * s, close.w * s, close.h * s, 3.0 * s, pal.hover_bg);
        }
        self.draw_text_c(rt, "✕", &self.center_fmt, close.x * s, (close.y + 4.0) * s, close.w * s, 16.0 * s, pal.text);
    }

    /// 次级按钮（C# FlatStyle.Flat：ColBtnBg + ColBtnBorder + ColText，悬停 ColBtnHover）。
    fn draw_plain_btn(
        &self,
        rt: &ID2D1RenderTarget,
        label: &str,
        r: Rect,
        s: f32,
        mouse: Option<(f32, f32)>,
    ) {
        let pal = self.frame.palette;
        let bg = if hovered(mouse, r.x, r.y, r.w, r.h) {
            pal.btn_hover
        } else {
            pal.btn_bg
        };
        self.fill_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 4.0 * s, bg);
        self.stroke_round(rt, r.x * s, r.y * s, r.w * s, r.h * s, 4.0 * s, pal.btn_border);
        let ty = r.y + (r.h - 16.0) / 2.0;
        self.draw_text_c(rt, label, &self.center_fmt, r.x * s, ty * s, r.w * s, 16.0 * s, pal.text);
    }

    // ---- 输入对话框（C# FetchCoverManual 2055；窗口内 overlay，几何严格对齐） ----

    fn draw_input(
        &self,
        rt: &ID2D1RenderTarget,
        f: &InputFrame,
        s: f32,
        client_w: f32,
        client_h: f32,
        mouse: Option<(f32, f32)>,
    ) {
        use crate::win::layout::{input_layout};
        let pal = self.frame.palette;
        let lay = input_layout(client_w, client_h);
        self.draw_overlay_chrome(rt, &f.caption, lay.x, lay.y, lay.cw, lay.ch, lay.close, s, mouse);
        // 粗体标题（C# 9.75pt Bold）
        self.draw_text(
            rt,
            &f.title,
            &self.bold_fmt,
            lay.title.x * s,
            lay.title.y * s,
            lay.title.w * s,
            18.0 * s,
            pal.text,
        );
        // 提示行（ColSubText）
        self.draw_text(
            rt,
            &f.hint,
            &self.body_fmt,
            lay.hint.x * s,
            lay.hint.y * s,
            lay.hint.w * s,
            18.0 * s,
            pal.sub_text,
        );
        // 文本框（C# TextBox：ColInputBg 底 + FixedSingle 1px 边框，9pt 文字）
        let t = lay.txt;
        self.fill_rect(rt, t.x * s, t.y * s, t.w * s, t.h * s, pal.input_bg);
        self.stroke_round(rt, t.x * s, t.y * s, t.w * s, t.h * s, 0.0, pal.border);
        let ty = t.y + (t.h - 16.0) / 2.0;
        self.draw_text(
            rt,
            &f.text,
            &self.body_fmt,
            (t.x + 3.0) * s,
            ty * s,
            (t.w - 6.0) * s,
            16.0 * s,
            pal.text,
        );
        // 插入符（1px 竖线；闪烁由 app 定时驱动）；v0.9.27 真实测量宽度，字号同 body_fmt(13.5)
        if f.caret_on {
            let prefix: String = f.text.chars().take(f.caret).collect();
            let cx = t.x + 3.0 + self.text_width(&prefix, 13.5);
            self.fill_rect(
                rt,
                cx * s,
                (t.y + 4.0) * s,
                if s > 1.0 { s } else { 1.0 },
                (t.h - 8.0) * s,
                pal.text,
            );
        }
        // 按钮：获取 / 取消（都是次级样式）
        self.draw_plain_btn(rt, "获取", lay.btn_ok, s, mouse);
        self.draw_plain_btn(rt, "取消", lay.btn_cancel, s, mouse);
    }

    // ---- 进度对话框（C# ProgressForm 4643；窗口内 overlay，几何严格对齐） ----

    fn draw_progress(
        &self,
        rt: &ID2D1RenderTarget,
        f: &ProgressFrame,
        s: f32,
        client_w: f32,
        client_h: f32,
        mouse: Option<(f32, f32)>,
    ) {
        use crate::win::layout::progress_layout;
        let pal = self.frame.palette;
        let lay = progress_layout(client_w, client_h);
        self.draw_overlay_chrome(rt, &f.title, lay.x, lay.y, lay.cw, lay.ch, lay.close, s, mouse);
        // 状态行（C# lblItem：ColSubText；尚无 Report 时为空）
        if !f.text.is_empty() {
            self.draw_text(
                rt,
                &f.text,
                &self.body_fmt,
                lay.label.x * s,
                lay.label.y * s,
                lay.label.w * s,
                22.0 * s,
                pal.sub_text,
            );
        }
        // DarkProgressBar（C# 4411：圆头 ColTrough 槽 + ColAccent 填充，最小宽 = 高）
        let b = lay.bar;
        self.fill_round(rt, b.x * s, b.y * s, b.w * s, b.h * s, b.h / 2.0 * s, pal.scroll_trough);
        let total = f.total.max(1) as f32;
        let w = b.w * (f.done as f32 / total).min(1.0);
        if w > 0.0 {
            let fw = if w > b.h { w } else { b.h };
            self.fill_round(rt, b.x * s, b.y * s, fw * s, b.h * s, b.h / 2.0 * s, pal.accent);
        }
        // 取消（C# btnCancel：只置 Canceled，不关框——✕ 才关；Rust 侧两者都关，偏差记提交信息）
        self.draw_plain_btn(rt, "取消", lay.btn_cancel, s, mouse);
    }

    // ---- 安装路径设置对话框（C# ConfigureGamePaths 2941；窗口内 overlay，几何对齐） ----

    fn draw_paths(
        &self,
        rt: &ID2D1RenderTarget,
        f: &PathsFrame,
        s: f32,
        client_w: f32,
        client_h: f32,
        mouse: Option<(f32, f32)>,
    ) {
        use crate::win::layout::{paths_layout, PATHS_LINE_H};
        let pal = self.frame.palette;
        let lay = paths_layout(client_w, client_h);
        self.draw_overlay_chrome(rt, &f.caption, lay.x, lay.y, lay.cw, lay.ch, lay.close, s, mouse);
        // 粗体标题（C# lblTitle 16,12，9.75pt Bold）
        self.draw_text(
            rt,
            "检索非平台 / 第三方安装的游戏（PC 标记）",
            &self.bold_fmt,
            lay.title.x * s,
            lay.title.y * s,
            lay.title.w * s,
            18.0 * s,
            pal.text,
        );
        // 提示两行（C# lblHint 16,38，ColSubText）
        self.draw_text(
            rt,
            "每行填写一个游戏安装根目录，程序会检索其中的一级游戏文件夹，",
            &self.body_fmt,
            lay.hint.x * s,
            lay.hint.y * s,
            lay.hint.w * s,
            18.0 * s,
            pal.sub_text,
        );
        self.draw_text(
            rt,
            "与修改器对应的游戏将显示 PC 标记。例如：D:\\Games",
            &self.body_fmt,
            lay.hint.x * s,
            (lay.hint.y + 18.0) * s,
            lay.hint.w * s,
            18.0 * s,
            pal.sub_text,
        );
        // 多行文本区（C# txt 16,78,428×120：ColInputBg 底 + FixedSingle 1px 边框）
        let t = lay.txt;
        self.fill_rect(rt, t.x * s, t.y * s, t.w * s, t.h * s, pal.input_bg);
        self.stroke_round(rt, t.x * s, t.y * s, t.w * s, t.h * s, 0.0, pal.border);
        let max_scroll = ((f.lines.len() as f32) * PATHS_LINE_H - t.h).max(0.0);
        let scroll = f.scroll.clamp(0.0, max_scroll);
        unsafe {
            let clip = rect_f(t.x * s, t.y * s, t.w * s, t.h * s);
            rt.PushAxisAlignedClip(&clip as *const _, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        for (i, line) in f.lines.iter().enumerate() {
            let y = t.y + 2.0 + i as f32 * PATHS_LINE_H - scroll;
            if y + PATHS_LINE_H <= t.y || y >= t.y + t.h {
                continue;
            }
            self.draw_text(
                rt,
                line,
                &self.body_fmt,
                (t.x + 4.0) * s,
                y * s,
                (t.w - 8.0) * s,
                16.0 * s,
                pal.text,
            );
            // 插入符（当前行；对话框常聚焦，闪烁相位由 app 驱动）；v0.9.27 真实测量宽度
            if i == f.caret_line && f.caret_on {
                let prefix: String = line.chars().take(f.caret_col).collect();
                let cx = t.x + 4.0 + self.text_width(&prefix, 13.5);
                self.fill_rect(
                    rt,
                    cx * s,
                    (y + 1.0) * s,
                    if s > 1.0 { s } else { 1.0 },
                    (PATHS_LINE_H - 2.0) * s,
                    pal.text,
                );
            }
        }
        unsafe {
            rt.PopAxisAlignedClip();
        }
        // 按钮：保存并检索 / 取消（次级样式，C# 268,214 / 364,214）；
        // v0.9.17 左下增"浏览..."（选目录）；粘贴走 Ctrl+V（v0.9.19 移除粘贴按钮）
        self.draw_plain_btn(rt, "浏览...", lay.btn_browse, s, mouse);
        self.draw_plain_btn(rt, "保存并检索", lay.btn_ok, s, mouse);
        self.draw_plain_btn(rt, "取消", lay.btn_cancel, s, mouse);
    }

    // ---- FLiNG 信息对话框（C# ShowFlingInfo 3456；窗口内 overlay，几何对齐） ----

    fn draw_fling(
        &self,
        rt: &ID2D1RenderTarget,
        f: &FlingFrame,
        s: f32,
        client_w: f32,
        client_h: f32,
        mouse: Option<(f32, f32)>,
    ) {
        use crate::win::layout::{fling_layout, FLING_ROW_H};
        let pal = self.frame.palette;
        let lay = fling_layout(client_w, client_h);
        self.draw_overlay_chrome(rt, &f.caption, lay.x, lay.y, lay.cw, lay.ch, lay.close, s, mouse);
        // lblQ "搜索"（C# 16,18；与搜索框同基线）
        self.draw_text(rt, "搜索", &self.body_fmt, (lay.x + 16.0) * s, lay.hint.y * s, 40.0 * s, 18.0 * s, pal.sub_text);
        // txtQ（C# TextBox：ColInputBg 底 + FixedSingle 1px 边框）
        let t = lay.qbox;
        self.fill_rect(rt, t.x * s, t.y * s, t.w * s, t.h * s, pal.input_bg);
        self.stroke_round(rt, t.x * s, t.y * s, t.w * s, t.h * s, 0.0, pal.border);
        let ty = t.y + (t.h - 16.0) / 2.0;
        self.draw_text(rt, &f.query, &self.body_fmt, (t.x + 3.0) * s, ty * s, (t.w - 6.0) * s, 16.0 * s, pal.text);
        // 插入符（聚焦且闪烁相位亮时）；v0.9.27 真实测量宽度，字号同 body_fmt(13.5)
        if f.q_focus && f.caret_on {
            let prefix: String = f.query.chars().take(f.caret).collect();
            let cx = t.x + 3.0 + self.text_width(&prefix, 13.5);
            self.fill_rect(rt, cx * s, (t.y + 4.0) * s, if s > 1.0 { s } else { 1.0 }, (t.h - 8.0) * s, pal.text);
        }
        // btnQ "搜索" / btnOpen "打开官方页面"（次级样式）
        self.draw_plain_btn(rt, "搜索", lay.btn_q, s, mouse);
        self.draw_plain_btn(rt, "打开官方页面", lay.btn_open, s, mouse);
        // lblHint（C# 492,19，ColSubText）
        self.draw_text(rt, "点击列表中的修改器即可下载", &self.body_fmt, lay.hint.x * s, lay.hint.y * s, lay.hint.w * s, 18.0 * s, pal.sub_text);
        // lblTitle 状态行（C# 16,50）
        if !f.title.is_empty() {
            self.draw_text(rt, &f.title, &self.body_fmt, lay.title.x * s, lay.title.y * s, lay.title.w * s, 18.0 * s, pal.sub_text);
        }
        // lvT（C# Details 两列：修改器文件 480 / 日期铺满余量，v5.30 fitCols）
        let col2 = (lay.list.w - 480.0).max(80.0);
        let col1 = lay.list.w - col2;
        let hd = lay.list_header;
        self.fill_rect(rt, hd.x * s, hd.y * s, hd.w * s, hd.h * s, pal.row_alt);
        self.draw_text(rt, "修改器文件", &self.small_fmt, (hd.x + 8.0) * s, (hd.y + (hd.h - 16.0) / 2.0) * s, col1 * s, 16.0 * s, pal.sub_text);
        self.draw_text(rt, "日期", &self.small_fmt, (hd.x + col1 + 8.0) * s, (hd.y + (hd.h - 16.0) / 2.0) * s, (col2 - 8.0) * s, 16.0 * s, pal.sub_text);
        // 数据区（裁剪：滚出视区的行不画到框外）
        let b = lay.list_body;
        unsafe {
            let clip = rect_f(b.x * s, b.y * s, b.w * s, b.h * s);
            rt.PushAxisAlignedClip(&clip as *const _, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        for (i, ff) in f.files.iter().enumerate() {
            let y = b.y + i as f32 * FLING_ROW_H - f.scroll;
            if y + FLING_ROW_H <= b.y || y >= b.y + b.h {
                continue;
            }
            let sel = f.sel == Some(i);
            let bg = if sel { pal.card_sel1 } else if i % 2 == 1 { pal.row_alt } else { pal.row };
            self.fill_rect(rt, b.x * s, y * s, b.w * s, FLING_ROW_H * s, bg);
            if sel {
                // 选中行左缘 2px 强调条（与主列表一致）
                self.fill_rect(rt, b.x * s, y * s, 2.0 * s, FLING_ROW_H * s, pal.accent);
            }
            let fg = if sel { pal.sel_text } else { pal.row_text };
            let tyy = (y + (FLING_ROW_H - 16.0) / 2.0) * s;
            self.draw_text(rt, &ff.title, &self.body_fmt, (b.x + 8.0) * s, tyy, (col1 - 12.0) * s, 16.0 * s, fg);
            self.draw_text(rt, &ff.date, &self.body_fmt, (b.x + col1 + 8.0) * s, tyy, (col2 - 8.0) * s, 16.0 * s, pal.sub_text);
        }
        unsafe {
            rt.PopAxisAlignedClip();
        }
        // 列表外框 1px
        self.stroke_round(rt, lay.list.x * s, lay.list.y * s, lay.list.w * s, lay.list.h * s, 0.0, pal.border);
    }
}