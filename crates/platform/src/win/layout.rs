//! 主窗口分区共享布局与命中测试（纯逻辑，可单测）。
//! 渲染层与 app 层用同一份几何计算，杜绝"画的位置"与"点的位置"漂移。
//! 坐标全部是逻辑像素（× dpi scale 后交给 D2D）。
//! 布局对齐 C# v5.33：左游戏列表（SplitterDistance=320）、右侧工具栏（rightTop 40）、
//! 文件列表四列（名称380/修改时间140/大小90/游戏填满）、底部状态栏 28。
use tm_core::view::SORT_OPTIONS;

use super::toolbar::{Rect, TOOLBAR_H};

// ---- 区域常量（逻辑像素） ----

/// 底部状态栏高度（C# bottom.Height = 28，884 行）。
pub const STATUS_H: f32 = 28.0;
/// 左面板宽度（C# split.SplitterDistance = 320，691 行）。
pub const LEFT_W: f32 = 320.0;
/// 分隔条宽度（C# SplitterWidth = 1）。
pub const SPLIT_W: f32 = 1.0;
/// 左面板"游戏列表 (N)"标题条高度（C# lblGameCount.Height = 34）。
pub const GAME_HEADER_H: f32 = 34.0;
/// 游戏列表项高度（C# GameListBox.ItemHeight = 58）。
pub const GAME_ITEM_H: f32 = 58.0;
/// 右侧工具栏高度（C# rightTop.Height = 40）。
pub const RIGHTBAR_H: f32 = 40.0;
/// 文件列表表头高度（C# ListView 默认列头 ≈ 23，取 24）。
pub const FILE_HEADER_H: f32 = 24.0;
/// 文件列表行高（对齐既有 ROW_H）。
pub const FILE_ROW_H: f32 = 32.0;
/// 文件列表行缩略图（C# imageList 24×24）。
pub const FILE_THUMB: f32 = 24.0;
/// 右侧面板左缘。
pub const RIGHT_X: f32 = LEFT_W + SPLIT_W;

// ---- 卡片/图块尺寸（对齐 render 的图块几何，C# panelTiles 流式布局） ----

pub const MARGIN: f32 = 16.0;
pub const GAP: f32 = 16.0;
pub const COVER: f32 = 96.0;
pub const CARD_PAD: f32 = 8.0;
pub const TITLE_H: f32 = 18.0;
pub const SUB_H: f32 = 14.0;

/// 左列表数据区顶部（工具栏下、标题条下）。
pub fn game_list_top() -> f32 {
    TOOLBAR_H + GAME_HEADER_H
}

/// 右侧内容区顶部（工具栏下、rightTop 下）。
pub fn content_top() -> f32 {
    TOOLBAR_H + RIGHTBAR_H
}

/// 单个游戏列表项矩形（scroll 为内容上移量）。
pub fn game_item_rect(i: usize, scroll: f32) -> Rect {
    Rect::new(0.0, game_list_top() + i as f32 * GAME_ITEM_H - scroll, LEFT_W, GAME_ITEM_H)
}

/// 命中第 i 项（调用方先保证 x < LEFT_W、y 在数据区内）。
pub fn game_index_at(y: f32, scroll: f32, count: usize) -> Option<usize> {
    let i = (y - game_list_top() + scroll) / GAME_ITEM_H;
    let i = i.floor() as isize;
    if i < 0 || i as usize >= count {
        None
    } else {
        Some(i as usize)
    }
}

/// 文件列表列宽（C# 812-815 固定三列 + 最后一列填满；866-872：avail>120 才撑满）。
pub struct ListCols {
    pub widths: [f32; 4],
    /// "游戏"列是否填满（false = 保持默认 220，右侧可能有横向空隙）。
    pub game_filled: bool,
}

pub fn list_cols(panel_w: f32) -> ListCols {
    let avail = panel_w - 380.0 - 140.0 - 90.0;
    if avail > 120.0 {
        ListCols { widths: [380.0, 140.0, 90.0, avail], game_filled: true }
    } else {
        ListCols { widths: [380.0, 140.0, 90.0, 220.0], game_filled: false }
    }
}

/// 文件列表数据区顶部（rightTop 下、表头下）。
pub fn file_list_top() -> f32 {
    content_top() + FILE_HEADER_H
}

/// 命中第 i 个文件行。
pub fn file_index_at(y: f32, scroll: f32, count: usize) -> Option<usize> {
    let i = (y - file_list_top() + scroll) / FILE_ROW_H;
    let i = i.floor() as isize;
    if i < 0 || i as usize >= count {
        None
    } else {
        Some(i as usize)
    }
}

/// 图块网格几何：(列数, 卡宽, 卡高)——与 render 的卡片绘制一致。
pub fn tiles_geom(panel_w: f32) -> (usize, f32, f32) {
    let cw = COVER + CARD_PAD * 2.0;
    let ch = COVER + CARD_PAD * 2.0 + TITLE_H + SUB_H;
    let cols = (((panel_w - MARGIN * 2.0) + GAP) / (cw + GAP)).floor().max(1.0) as usize;
    (cols, cw, ch)
}

/// 图块网格首卡相对面板左缘的水平起点：网格比内容区窄时把剩余空间
/// 均分到两侧（居中），避免右侧出现大片空白（渲染与命中共用同一计算）。
pub fn tiles_origin_x(panel_w: f32) -> f32 {
    let cw = COVER + CARD_PAD * 2.0;
    let (cols, _, _) = tiles_geom(panel_w);
    let used = cols as f32 * cw + (cols as f32 - 1.0) * GAP;
    let avail = panel_w - MARGIN * 2.0;
    MARGIN + ((avail - used) / 2.0).max(0.0)
}

/// 命中第 i 个图块（panel_left = RIGHT_X；命中卡与卡之间空隙时返回 None）。
pub fn tile_index_at(panel_left: f32, panel_w: f32, x: f32, y: f32, scroll: f32, count: usize) -> Option<usize> {
    let (cols, cw, ch) = tiles_geom(panel_w);
    let lx = x - panel_left - tiles_origin_x(panel_w);
    let ly = y - content_top() - MARGIN + scroll;
    if lx < 0.0 || ly < 0.0 {
        return None;
    }
    let col = (lx / (cw + GAP)).floor();
    let row = (ly / (ch + GAP)).floor();
    if col as usize >= cols || lx - col * (cw + GAP) > cw || ly - row * (ch + GAP) > ch {
        return None;
    }
    let i = row as usize * cols + col as usize;
    if i < count {
        Some(i)
    } else {
        None
    }
}

/// 滚动夹取：[0, 内容高 - 可视高]。
pub fn clamp_scroll(scroll: f32, content_h: f32, view_h: f32) -> f32 {
    scroll.clamp(0.0, (content_h - view_h).max(0.0))
}

// ---- 自绘滚动条（C# DarkVScroll 63-155：宽 14、thumb 最短 30、行制滚动） ----

/// 滚动条槽宽（逻辑像素）。
pub const SB_W: f32 = 14.0;
/// thumb 最小长度（C# ThumbLen 下限 30）。
pub const SB_MIN_THUMB: f32 = 30.0;

/// 滚动条几何（thumb 相对滚动区顶部的偏移与长度）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SbGeom {
    pub thumb_len: f32,
    pub thumb_y: f32,
}

/// 可见行数（C# ClientSize.Height / ItemHeight，至少 1）。
fn sb_page(view_h: f32, item_h: f32) -> usize {
    (view_h / item_h).floor().max(1.0) as usize
}

/// 滚动条几何：None = 内容不足一屏（C# SyncScrollbars 只在该情况隐藏）。
/// scroll 为像素滚动量；行制换算与 C# ThumbRect 一致。
pub fn sb_geom(view_h: f32, item_h: f32, count: usize, scroll: f32) -> Option<SbGeom> {
    if count == 0 || item_h <= 0.0 || view_h <= 0.0 {
        return None;
    }
    let page = sb_page(view_h, item_h);
    if count <= page {
        return None;
    }
    // C# ThumbLen = Height * Page / Count，夹取 [30, Height]
    let thumb_len =
        (view_h * page as f32 / count as f32).clamp(SB_MIN_THUMB, view_h);
    let range = count as f32 - page as f32; // 可滚行数
    let top = (scroll / item_h).clamp(0.0, range);
    let track = view_h - thumb_len;
    let thumb_y = if range <= 0.0 || track <= 0.0 {
        0.0
    } else {
        top / range * track
    };
    Some(SbGeom { thumb_len, thumb_y })
}

/// 槽点击跳转（C# OnMouseDown：center = Y/Height*Count，Request(center - Page/2)）。
/// y_off = 点击点相对滚动区顶部的偏移；返回新滚动量（像素）。
pub fn sb_jump(scroll: f32, y_off: f32, view_h: f32, item_h: f32, count: usize) -> f32 {
    if view_h <= 0.0 || item_h <= 0.0 || count == 0 {
        return scroll.clamp(0.0, 0.0);
    }
    let page = sb_page(view_h, item_h);
    let center = y_off / view_h * count as f32; // 点击处 ≈ 第几行
    let target = (center - page as f32 / 2.0) * item_h;
    let range = ((count as f32 - page as f32) * item_h).max(0.0);
    target.clamp(0.0, range)
}

/// thumb 拖拽映射（C# OnMouseMove：y 夹取 [0, track] 后按比例换算行）。
/// drag_off = 按下点相对 thumb 顶部的偏移；返回新滚动量（像素）。
pub fn sb_drag(scroll: f32, y_off: f32, y: f32, view_h: f32, item_h: f32, count: usize) -> f32 {
    let Some(g) = sb_geom(view_h, item_h, count, scroll) else {
        return scroll;
    };
    let track = view_h - g.thumb_len;
    if track <= 0.0 {
        return scroll;
    }
    let range = (count as f32 - sb_page(view_h, item_h) as f32) * item_h;
    let y = (y - y_off).clamp(0.0, track);
    y / track * range
}

// ---- 右侧工具栏（C# rightTop 741-772） ----

/// 右侧工具栏命中目标。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RightTarget {
    Run,
    OpenDir,
    SortCombo,
    SortItem(usize),
    /// "以管理员运行"复选框（C# chkAdmin 666；仅文件列表视图可见）。
    AdminCheck,
}

/// 右侧工具栏布局：运行（图块视图隐藏）/ 打开修改器文件夹 / 排序标签+下拉 /
/// 以管理员运行复选框（图块视图隐藏）。
pub struct RightBarLayout {
    /// 运行按钮（C# 图块视图隐藏 btnRun，4018 行；None = 不画不命中）。
    pub run: Option<Rect>,
    pub open_dir: Rect,
    pub sort_label: Rect,
    pub sort_combo: Rect,
    /// "以管理员运行"复选框命中区（C# chkAdmin Location=(408,10)；None = 图块视图）。
    pub admin_check: Option<Rect>,
    /// 排序下拉展开时的选项矩形（弹层盖在内容之上）。
    pub sort_items: Vec<Rect>,
}

impl RightBarLayout {
    /// tiles = 图块视图（决定 open_dir/sort 的位置；C# 3962/4013 布局切换）。
    pub fn compute(tiles: bool, origin_x: f32, origin_y: f32) -> Self {
        let run = if tiles {
            None
        } else {
            Some(Rect::new(origin_x + 10.0, origin_y + 7.0, 84.0, 26.0))
        };
        // 打开修改器文件夹（C#：图块视图 10,7；列表视图 102,7）
        let open_dir = Rect::new(origin_x + if tiles { 10.0 } else { 102.0 }, origin_y + 7.0, 148.0, 26.0);
        let sort_label = Rect::new(origin_x + if tiles { 166.0 } else { 258.0 }, origin_y + 12.0, 24.0, 16.0);
        let sort_combo = Rect::new(origin_x + if tiles { 202.0 } else { 294.0 }, origin_y + 8.0, 106.0, 24.0);
        let sort_items = SORT_OPTIONS
            .iter()
            .enumerate()
            .map(|(i, _)| Rect::new(sort_combo.x, origin_y + RIGHTBAR_H + i as f32 * 28.0, 120.0, 28.0))
            .collect();
        // C# chkAdmin (408,10)：图块视图隐藏（3958），文件列表视图显示（3891）。
        let admin_check = if tiles {
            None
        } else {
            Some(Rect::new(origin_x + 408.0, origin_y + 10.0, 130.0, 20.0))
        };
        RightBarLayout { run, open_dir, sort_label, sort_combo, admin_check, sort_items }
    }

    /// 命中测试：先判排序弹层（展开态），再判按钮/下拉本体。
    pub fn hit(&self, x: f32, y: f32, sort_open: bool) -> Option<RightTarget> {
        if sort_open {
            for (i, r) in self.sort_items.iter().enumerate() {
                if r.contains(x, y) {
                    return Some(RightTarget::SortItem(i));
                }
            }
        }
        if let Some(run) = self.run {
            if run.contains(x, y) {
                return Some(RightTarget::Run);
            }
        }
        if self.open_dir.contains(x, y) {
            return Some(RightTarget::OpenDir);
        }
        if self.sort_combo.contains(x, y) {
            return Some(RightTarget::SortCombo);
        }
        if let Some(a) = self.admin_check {
            if a.contains(x, y) {
                return Some(RightTarget::AdminCheck);
            }
        }
        None
    }
}

// ---- 右键菜单（C# AttachGameMenu 1183：ContextMenuStrip 暗色菜单） ----
// 偏差（记入提交信息）：菜单是窗口内 overlay，不是 OS 级弹出菜单——
// 避免新窗口类与嵌套消息泵，视觉/交互对齐。

/// 菜单项文字（C# ToolStripMenuItem 默认 9pt）。
pub const MENU_FONT: f32 = 12.0;
/// 菜单项高度（Windows 暗色菜单惯例）。
pub const MENU_ITEM_H: f32 = 24.0;
/// 分隔条占高。
pub const MENU_SEP_H: f32 = 7.0;
/// 菜单文字左缩进。
pub const MENU_PAD_X: f32 = 26.0;
/// 菜单最小宽度。
pub const MENU_MIN_W: f32 = 150.0;
/// 菜单上下内边距。
pub const MENU_PAD_Y: f32 = 4.0;

/// 一行菜单（sep = 分隔条，不可点）。
pub struct MenuRow {
    pub sep: bool,
    pub rect: Rect,
}

/// 菜单整体几何（渲染与命中共用）。
pub struct MenuLayout {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub rows: Vec<MenuRow>,
}

/// 估算文字宽度（无 D2D 测量时的布局近似）：
/// CJK/全角（≥0x2E80）≈ 1em，其余 ≈ 0.55em。
pub fn est_text_w(s: &str, font_px: f32) -> f32 {
    s.chars()
        .map(|c| if (c as u32) >= 0x2E80 { font_px } else { font_px * 0.55 })
        .sum()
}

/// 菜单布局：items = (文字, 是否分隔条)；(x, y) 为期望弹出点（光标处）。
/// 越出右/下缘时向左/上翻转（C# ContextMenuStrip 自动翻转的近似），再夹到非负。
pub fn menu_layout(items: &[(String, bool)], client_w: f32, client_h: f32, x: f32, y: f32) -> MenuLayout {
    let mut w = MENU_MIN_W;
    let mut h = MENU_PAD_Y * 2.0;
    for (t, sep) in items {
        if *sep {
            h += MENU_SEP_H;
        } else {
            h += MENU_ITEM_H;
            w = w.max(est_text_w(t, MENU_FONT) + MENU_PAD_X + 12.0);
        }
    }
    let mut x = x;
    let mut y = y;
    if y + h > client_h {
        y -= h;
    }
    if x + w > client_w {
        x -= w;
    }
    let x = x.max(0.0);
    let y = y.max(0.0);
    let mut rows = Vec::with_capacity(items.len());
    let mut ry = y + MENU_PAD_Y;
    for (_, sep) in items {
        if *sep {
            rows.push(MenuRow {
                sep: true,
                rect: Rect::new(x, ry, w, MENU_SEP_H),
            });
            ry += MENU_SEP_H;
        } else {
            rows.push(MenuRow {
                sep: false,
                rect: Rect::new(x, ry, w, MENU_ITEM_H),
            });
            ry += MENU_ITEM_H;
        }
    }
    MenuLayout { x, y, w, h, rows }
}

impl MenuLayout {
    /// 命中非分隔条行 → items 下标（含分隔条的原序列下标）。
    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        self.rows
            .iter()
            .enumerate()
            .find(|(_, r)| !r.sep && r.rect.contains(x, y))
            .map(|(i, _)| i)
    }
}

// ---- DarkMsg 模态框（C# DarkMsgForm 4460：无边框对话框） ----
// 偏差（记入提交信息）：实现为窗口内 overlay，不是独立窗口——
// 布局/按钮/图标严格对齐 C# 几何。

/// 标题栏高度（C# DarkWin.AddTitleBar panel 32）。
pub const MODAL_TITLE_H: f32 = 32.0;
/// 正文文字（C# Microsoft YaHei UI 9.75pt）。
pub const MODAL_FONT: f32 = 13.0;
/// 折行宽度（C# lbl.MaximumSize.Width = 420）。
pub const MODAL_TEXT_W: f32 = 420.0;
/// 按钮尺寸/间距（C# bw=84, bh=30, gap=12）。
pub const MODAL_BTN_W: f32 = 84.0;
pub const MODAL_BTN_H: f32 = 30.0;
/// 对话框最小宽度（C# cw = max(w, 300)）。
pub const MODAL_MIN_W: f32 = 300.0;

/// DarkMsg 几何：close = ✕ 按钮；btns = [主按钮(是/确定), 次按钮(否)?]；
/// text = 正文占区；icon = 图标 32×32。
pub struct ModalLayout {
    pub x: f32,
    pub y: f32,
    pub cw: f32,
    pub ch: f32,
    pub close: Rect,
    pub btns: Vec<Rect>,
    pub text: Rect,
    pub icon: Rect,
}

/// 折行测量（C# MeasureWrapped 4537 移植）：token 贪心折行——
/// CJK 逐字一个 token，连续非 CJK（<0x2E80）一个 token，空格作断点；
/// 行高 lh = font_px + 4（C# max(font.Height-2, "国"高)），th = lines*lh + 2。
/// 返回 (行数, 文本高 th, 最宽行宽——夹到 width)。
pub fn wrap_text(text: &str, width: f32, font_px: f32) -> (usize, f32, f32) {
    let lh = font_px + 4.0;
    let mut lines = 0usize;
    let mut maxw = 0.0f32;
    for seg in text.split('\n') {
        let seg = seg.trim_end_matches('\r');
        if seg.is_empty() {
            lines += 1;
            continue;
        }
        let toks = wrap_tokens(seg);
        let mut cur = String::new();
        for t in &toks {
            if cur.is_empty() {
                cur.push_str(t);
            } else {
                let mut test = cur.clone();
                test.push(' ');
                test.push_str(t);
                if est_text_w(&test, font_px) > width {
                    maxw = maxw.max(est_text_w(&cur, font_px));
                    lines += 1;
                    cur = t.to_string();
                } else {
                    cur = test;
                }
            }
        }
        maxw = maxw.max(est_text_w(&cur, font_px));
        lines += 1;
    }
    (lines, lines as f32 * lh + 2.0, maxw.min(width))
}

/// C# MeasureWrapped 的 token 拆分：连续非 CJK 一个词，CJK 逐字（每字独立 token），
/// 空格/Tab 断点。
fn wrap_tokens(seg: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_word = false; // cur 是否为"非 CJK 词"累积中
    let flush = |out: &mut Vec<String>, cur: &mut String, in_word: &mut bool| {
        if !cur.is_empty() {
            out.push(std::mem::take(cur));
        }
        *in_word = false;
    };
    for ch in seg.chars() {
        if ch == ' ' || ch == '\t' {
            flush(&mut out, &mut cur, &mut in_word);
            continue;
        }
        if (ch as u32) < 0x2E80 {
            if !in_word {
                flush(&mut out, &mut cur, &mut in_word);
                in_word = true;
            }
            cur.push(ch);
        } else {
            // CJK：每字独立 token，先冲掉已累积的词
            flush(&mut out, &mut cur, &mut in_word);
            out.push(ch.to_string());
        }
    }
    flush(&mut out, &mut cur, &mut in_word);
    out
}

/// DarkMsg 布局：居中于客户区；文本折行 → 尺寸 → 按钮/图标/关闭钮就位。
/// yes_no = 是/否 双按钮（btns[0]=是·主，btns[1]=否·次）；否则单"确定"。
pub fn modal_layout(text: &str, yes_no: bool, client_w: f32, client_h: f32) -> ModalLayout {
    let (_, th, tw) = wrap_text(text, MODAL_TEXT_W, MODAL_FONT);
    let n = if yes_no { 2 } else { 1 };
    let btn_total = n as f32 * MODAL_BTN_W + (n - 1) as f32 * 12.0;
    // C#: w = max(64+tw+24, btnW+40)；cw = max(w, 300)
    let w = (64.0 + tw + 24.0).max(btn_total + 40.0).max(MODAL_MIN_W);
    // C#: h = 20+th+20+bh+16；ClientSize = (cw, h+32)
    let ch = MODAL_TITLE_H + 20.0 + th + 20.0 + MODAL_BTN_H + 16.0;
    let x = ((client_w - w) / 2.0).max(0.0);
    let y = ((client_h - ch) / 2.0).max(0.0);
    let close = Rect::new(x + w - 36.0, y + 4.0, 30.0, 24.0);
    // C# label body(64,20) → 屏幕 (64, 52)；图标 body(20,22) → (20, 54)
    let text_rect = Rect::new(x + 64.0, y + MODAL_TITLE_H + 20.0, MODAL_TEXT_W, th + 4.0);
    let icon = Rect::new(x + 20.0, y + MODAL_TITLE_H + 22.0, 32.0, 32.0);
    // C# 按钮 body by = 20+th+20 → 屏幕 72+th；bx = cw-20-btnW+i*(bw+gap)
    let by = y + MODAL_TITLE_H + 20.0 + th + 20.0;
    let bx0 = x + w - 20.0 - btn_total;
    let mut btns = vec![Rect::new(bx0, by, MODAL_BTN_W, MODAL_BTN_H)];
    if yes_no {
        btns.push(Rect::new(bx0 + MODAL_BTN_W + 12.0, by, MODAL_BTN_W, MODAL_BTN_H));
    }
    ModalLayout { x, y, cw: w, ch, close, btns, text: text_rect, icon }
}

// ---- 输入对话框（C# FetchCoverManual 2055：FixedDialog 400×150） ----
// 偏差（记入提交信息）：C# 是系统标题栏的独立小窗，这里实现为主窗口内
// overlay（自绘 32px 标题栏，与 DarkMsg/ProgressForm 同一套外观）。
// C# 控件坐标是纯客户区坐标；overlay 版整体下移 MODAL_TITLE_H。

/// 输入框宽（C# ClientSize.Width = 400）。
pub const INPUT_W: f32 = 400.0;
/// 正文高（C# ClientSize.Height = 150，不含标题栏）。
pub const INPUT_H: f32 = 150.0;
/// 文本框宽（C# txt 368×24）。
pub const INPUT_TXT_W: f32 = 368.0;
pub const INPUT_TXT_H: f32 = 24.0;
/// 按钮尺寸（C# 74×28）。
pub const INPUT_BTN_W: f32 = 74.0;
pub const INPUT_BTN_H: f32 = 28.0;
/// 正文文字（C# lblTitle 9.75pt Bold / lblHint 同字号）。
pub const INPUT_FONT: f32 = 13.0;

/// 输入框几何：close = ✕；txt = 文本框；btn_ok = "获取"；btn_cancel = "取消"；
/// title/hint = 两行文字占区。
pub struct InputLayout {
    pub x: f32,
    pub y: f32,
    pub cw: f32,
    pub ch: f32,
    pub close: Rect,
    pub title: Rect,
    pub hint: Rect,
    pub txt: Rect,
    pub btn_ok: Rect,
    pub btn_cancel: Rect,
}

/// 输入框布局：固定 400×182（32 标题 + 150 正文），居中。
/// C# 坐标：lblTitle(16,14)、lblHint(16,46)、txt(16,72,368×24)、
/// btnOk(224,110,74×28)、btnNo(310,110,74×28)。
pub fn input_layout(client_w: f32, client_h: f32) -> InputLayout {
    let cw = INPUT_W;
    let ch = MODAL_TITLE_H + INPUT_H;
    let x = ((client_w - cw) / 2.0).max(0.0);
    let y = ((client_h - ch) / 2.0).max(0.0);
    InputLayout {
        x,
        y,
        cw,
        ch,
        close: Rect::new(x + cw - 36.0, y + 4.0, 30.0, 24.0),
        title: Rect::new(x + 16.0, y + MODAL_TITLE_H + 14.0, cw - 32.0, 18.0),
        hint: Rect::new(x + 16.0, y + MODAL_TITLE_H + 46.0, cw - 32.0, 18.0),
        txt: Rect::new(x + 16.0, y + MODAL_TITLE_H + 72.0, INPUT_TXT_W, INPUT_TXT_H),
        btn_ok: Rect::new(x + 224.0, y + MODAL_TITLE_H + 110.0, INPUT_BTN_W, INPUT_BTN_H),
        btn_cancel: Rect::new(x + 310.0, y + MODAL_TITLE_H + 110.0, INPUT_BTN_W, INPUT_BTN_H),
    }
}

// ---- 进度对话框（C# ProgressForm 4643：无边框 420×140） ----
// 偏差（记入提交信息）：C# 是 CenterParent 无边框独立窗；这里为主窗口内
// overlay。C# 结构 = 标题栏(Dock Top 32) + body Panel(Dock Fill 420×108)，
// 控件在 body 内坐标 (16,22)/(16,48)/(330,76) → 窗口坐标 +32。

/// 进度框宽（C# ClientSize.Width = 420）。
pub const PROG_W: f32 = 420.0;
/// 正文高（C# ClientSize.Height = 140，含 body 108）。
pub const PROG_H: f32 = 140.0;
/// 进度条高（C# DarkProgressBar Height = 12）。
pub const PROG_BAR_H: f32 = 12.0;
/// 取消按钮（C# 74×26）。
pub const PROG_BTN_W: f32 = 74.0;
pub const PROG_BTN_H: f32 = 26.0;

/// 进度框几何：close = ✕（= Canceled）；label = 状态行；bar = 进度条；
/// btn_cancel = "取消"。
pub struct ProgressLayout {
    pub x: f32,
    pub y: f32,
    pub cw: f32,
    pub ch: f32,
    pub close: Rect,
    pub label: Rect,
    pub bar: Rect,
    pub btn_cancel: Rect,
}

/// 进度框布局：固定 420×172（32 标题 + 140 正文），居中。
pub fn progress_layout(client_w: f32, client_h: f32) -> ProgressLayout {
    let cw = PROG_W;
    let ch = MODAL_TITLE_H + PROG_H;
    let x = ((client_w - cw) / 2.0).max(0.0);
    let y = ((client_h - ch) / 2.0).max(0.0);
    ProgressLayout {
        x,
        y,
        cw,
        ch,
        close: Rect::new(x + cw - 36.0, y + 4.0, 30.0, 24.0),
        // C# body(16,22,388×22) → 窗口 (16,54)
        label: Rect::new(x + 16.0, y + MODAL_TITLE_H + 22.0, cw - 32.0, 22.0),
        // C# body(16,48,388×12) → 窗口 (16,80)
        bar: Rect::new(x + 16.0, y + MODAL_TITLE_H + 48.0, cw - 32.0, PROG_BAR_H),
        // C# body(330,76,74×26) → 窗口 (330,108)
        btn_cancel: Rect::new(x + 330.0, y + MODAL_TITLE_H + 76.0, PROG_BTN_W, PROG_BTN_H),
    }
}

// ---- FLiNG 信息对话框（C# ShowFlingInfo 3456：700×560，MinSize 560×420） ----
// 偏差（记入提交信息）：C# 是 CenterParent 独立 Form（frmFlingInfo），这里为
// 主窗口内 overlay。控件坐标是 C# 纯客户区坐标，整体下移 MODAL_TITLE_H。

/// 对话框宽（C# ClientSize 700）。
pub const FLING_W: f32 = 700.0;
/// 对话框高（C# ClientSize 560）。
pub const FLING_H: f32 = 560.0;
/// 最小宽（C# MinimumSize.Width = 560）。
pub const FLING_MIN_W: f32 = 560.0;
/// 最小高（C# MinimumSize.Height = 420）。
pub const FLING_MIN_H: f32 = 420.0;
/// 列表行高（偏差：C# ListView 默认约 22，这里与主列表统一 32 保证点击精度）。
pub const FLING_ROW_H: f32 = 30.0;

/// FLiNG 信息框几何：close = ✕；qbox = 搜索框；btn_q/btn_open = 两按钮；
/// hint = "点击列表中的修改器即可下载"；title = lblTitle 状态行；
/// list = 整个 ListView 区（含表头）；list_header = 表头行；list_body = 数据区。
pub struct FlingLayout {
    pub x: f32,
    pub y: f32,
    pub cw: f32,
    pub ch: f32,
    pub close: Rect,
    pub qbox: Rect,
    pub btn_q: Rect,
    pub btn_open: Rect,
    pub hint: Rect,
    pub title: Rect,
    pub list: Rect,
    pub list_header: Rect,
    pub list_body: Rect,
}

/// FLiNG 信息框布局：700×560 夹取到客户区（不小于 MinSize 560×420），居中。
/// C# 坐标：lblQ(16,18)、txtQ(52,14,250×23)、btnQ(310,14,60)、
/// btnOpen(378,14,104)、lblHint(492,19)、lblTitle(16,50)、
/// lvT(16,78,652×430，Anchor 四边铺满) → 宽随 cw 伸缩。
pub fn fling_layout(client_w: f32, client_h: f32) -> FlingLayout {
    let cw = FLING_W.min((client_w - 24.0).max(FLING_MIN_W.min(client_w)));
    let ch = FLING_H.min((client_h - 24.0).max(FLING_MIN_H.min(client_h)));
    let x = ((client_w - cw) / 2.0).max(0.0);
    let y = ((client_h - ch) / 2.0).max(0.0);
    let top = y + MODAL_TITLE_H;
    // lvT 宽 652 = 700-32-16；随宽度伸缩（Anchor Top|Bottom|Left|Right）
    let list_w = cw - 32.0;
    let list_h = ch - MODAL_TITLE_H - 78.0 - 16.0;
    FlingLayout {
        x,
        y,
        cw,
        ch,
        close: Rect::new(x + cw - 36.0, y + 4.0, 30.0, 24.0),
        // C# lblQ(16,18)：渲染在 draw 里画文字，命中区并入 qbox 左侧不必单独测
        qbox: Rect::new(x + 52.0, top + 14.0, 250.0, 24.0),
        btn_q: Rect::new(x + 310.0, top + 13.0, 60.0, 26.0),
        btn_open: Rect::new(x + 378.0, top + 13.0, 104.0, 26.0),
        hint: Rect::new(x + 492.0, top + 17.0, 180.0, 20.0),
        // lblTitle(16,50) → top+50；单行高 20
        title: Rect::new(x + 16.0, top + 48.0, list_w, 20.0),
        list: Rect::new(x + 16.0, top + 78.0, list_w, list_h),
        list_header: Rect::new(x + 16.0, top + 78.0, list_w, FILE_HEADER_H),
        list_body: Rect::new(x + 16.0, top + 78.0 + FILE_HEADER_H, list_w, list_h - FILE_HEADER_H),
    }
}

/// 列表数据区行命中：返回行下标（越界/表头 None）。scroll = 已滚动像素。
pub fn fling_row_at(lay: &FlingLayout, y: f32, scroll: f32, count: usize) -> Option<usize> {
    if y < lay.list_body.y || y >= lay.list_body.y + lay.list_body.h {
        return None;
    }
    let i = ((y - lay.list_body.y + scroll) / FLING_ROW_H) as usize;
    if i < count {
        Some(i)
    } else {
        None
    }
}

// ---- 安装路径设置对话框（C# ConfigureGamePaths 2941：FixedDialog 460×260） ----
// 偏差（记入提交信息）：C# 是 CenterParent 独立窗；这里为主窗口内 overlay。
// C# 纯客户区坐标 (16,12)/(16,38)/(16,78,428×120)/(268,214)/(364,214) → 整体 +MODAL_TITLE_H。

/// 对话框宽（C# ClientSize.Width = 460）。
pub const PATHS_W: f32 = 460.0;
/// 正文高（C# ClientSize.Height = 260，不含标题栏）。
pub const PATHS_H: f32 = 260.0;
/// 多行文本行高（C# TextBox 9pt，这里与正文行距一致）。
pub const PATHS_LINE_H: f32 = 18.0;

/// 安装路径对话框几何：close = ✕；title = 粗体标题行；hint = 提示两行；
/// txt = 多行文本区；btn_ok = "保存并检索"；btn_cancel = "取消"；
/// v0.9.17 增：btn_browse = "浏览..."（选目录）、btn_paste = "粘贴"（剪贴板）。
pub struct PathsLayout {
    pub x: f32,
    pub y: f32,
    pub cw: f32,
    pub ch: f32,
    pub close: Rect,
    pub title: Rect,
    pub hint: Rect,
    pub txt: Rect,
    pub btn_ok: Rect,
    pub btn_cancel: Rect,
    pub btn_browse: Rect,
    pub btn_paste: Rect,
}

/// 安装路径对话框布局：固定 460×292（32 标题 + 260 正文），居中。
pub fn paths_layout(client_w: f32, client_h: f32) -> PathsLayout {
    let cw = PATHS_W;
    let ch = MODAL_TITLE_H + PATHS_H;
    let x = ((client_w - cw) / 2.0).max(0.0);
    let y = ((client_h - ch) / 2.0).max(0.0);
    let top = y + MODAL_TITLE_H;
    PathsLayout {
        x,
        y,
        cw,
        ch,
        close: Rect::new(x + cw - 36.0, y + 4.0, 30.0, 24.0),
        title: Rect::new(x + 16.0, top + 12.0, cw - 32.0, 18.0),
        hint: Rect::new(x + 16.0, top + 38.0, cw - 32.0, 36.0),
        txt: Rect::new(x + 16.0, top + 78.0, 428.0, 120.0),
        btn_ok: Rect::new(x + 268.0, top + 214.0, 90.0, 30.0),
        btn_cancel: Rect::new(x + 364.0, top + 214.0, 80.0, 30.0),
        // v0.9.17：左下"浏览..."/"粘贴"（与 C# 按钮同行高 30，左对齐文本区）
        btn_browse: Rect::new(x + 16.0, top + 214.0, 90.0, 30.0),
        btn_paste: Rect::new(x + 112.0, top + 214.0, 80.0, 30.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fling_layout_geometry() {
        // 大窗口：700×560 原尺寸居中
        let lay = fling_layout(1200.0, 900.0);
        assert_eq!((lay.cw, lay.ch), (700.0, 560.0));
        assert_eq!(lay.x, 250.0);
        assert_eq!(lay.y, 170.0);
        // 控件相对面板偏移：qbox(52, 32+14)、btn_open 右缘 378+104=482 < cw-16
        assert_eq!(lay.qbox.x - lay.x, 52.0);
        assert_eq!(lay.qbox.y - lay.y, 32.0 + 14.0);
        assert!(lay.btn_open.x + lay.btn_open.w <= lay.x + lay.cw - 16.0);
        // 列表区四边距 16；表头在数据区上方
        assert_eq!(lay.list.x - lay.x, 16.0);
        assert_eq!(lay.list.y - lay.y, 32.0 + 78.0);
        assert!(lay.list_body.y > lay.list_header.y);
        assert!((lay.list_body.y + lay.list_body.h) <= lay.y + lay.ch);
        // 客户区大于 MinSize：随客户区缩边（四周留 12px），不触发 560×420 下限
        let small = fling_layout(600.0, 460.0);
        assert_eq!((small.cw, small.ch), (576.0, 436.0));
        // 极小窗口：不超过客户区
        let tiny = fling_layout(500.0, 400.0);
        assert!(tiny.cw <= 500.0 && tiny.ch <= 400.0);
    }

    #[test]
    fn fling_row_hit_bounds() {
        let lay = fling_layout(1200.0, 900.0);
        // 数据区第一行中心 / 第三行 / 表头上 / 越界
        let y0 = lay.list_body.y + 1.0;
        assert_eq!(fling_row_at(&lay, y0, 0.0, 3), Some(0));
        assert_eq!(fling_row_at(&lay, y0 + FLING_ROW_H * 2.0, 0.0, 3), Some(2));
        assert_eq!(fling_row_at(&lay, lay.list_header.y + 2.0, 0.0, 3), None);
        assert_eq!(fling_row_at(&lay, y0 + FLING_ROW_H * 2.0, 0.0, 2), None, "只有 2 行时第 3 行 None");
        // 滚动后：视觉上第一行对应下标 scroll/ROW_H
        assert_eq!(fling_row_at(&lay, y0, FLING_ROW_H, 5), Some(1));
    }

    #[test]
    fn list_cols_fill_last_column() {
        let wide = list_cols(810.0); // avail = 810-610 = 200 > 120
        assert!(wide.game_filled);
        assert_eq!(wide.widths, [380.0, 140.0, 90.0, 200.0]);
        let narrow = list_cols(660.0); // avail = 50 ≤ 120
        assert!(!narrow.game_filled);
        assert_eq!(narrow.widths[3], 220.0);
    }

    #[test]
    fn game_index_bounds() {
        // 第 0 项从 game_list_top() 开始
        let top = game_list_top();
        assert_eq!(game_index_at(top + 10.0, 0.0, 5), Some(0));
        assert_eq!(game_index_at(top + 58.0 * 3.0 + 1.0, 0.0, 5), Some(3));
        assert_eq!(game_index_at(top + 58.0 * 5.0, 0.0, 5), None, "越界");
        assert_eq!(game_index_at(top - 1.0, 0.0, 5), None, "标题条上");
        assert_eq!(game_index_at(top + 10.0, 58.0, 5), Some(1), "滚动后");
    }

    #[test]
    fn file_index_bounds() {
        let top = file_list_top();
        assert_eq!(file_index_at(top + 1.0, 0.0, 2), Some(0));
        assert_eq!(file_index_at(top + 33.0, 0.0, 3), Some(1));
        assert_eq!(file_index_at(top + 33.0, 0.0, 1), None);
        assert_eq!(file_index_at(top + 33.0, 32.0, 3), Some(2));
    }

    #[test]
    fn tile_index_hits_card_not_gap() {
        let (cols, cw, ch) = tiles_geom(800.0);
        assert!(cols >= 2);
        let ox = tiles_origin_x(800.0);
        // 网格居中：面板 800 有剩余空间，起点应大于 MARGIN
        assert!(ox > MARGIN, "居中后起点右移");
        // 第一张卡中心
        let x = RIGHT_X + ox + cw / 2.0;
        let y = content_top() + MARGIN + ch / 2.0;
        assert_eq!(tile_index_at(RIGHT_X, 800.0, x, y, 0.0, 10), Some(0));
        // 卡右缘外 1px（空隙）不命中
        let gx = RIGHT_X + ox + cw + 1.0;
        assert_eq!(tile_index_at(RIGHT_X, 800.0, gx, y, 0.0, 10), None);
        // 第二列第一行
        let x2 = RIGHT_X + ox + (cw + GAP) + 2.0;
        assert_eq!(tile_index_at(RIGHT_X, 800.0, x2, y, 0.0, 10), Some(1));
        // 滚动后第一行变第二行
        assert_eq!(tile_index_at(RIGHT_X, 800.0, x, y, ch + GAP, 10), Some(cols));
        // 越界
        assert_eq!(tile_index_at(RIGHT_X, 800.0, x, y, 0.0, 0), None);
    }

    #[test]
    fn tiles_origin_centers_leftover() {
        // 面板刚好放 6 列（1120 窗口：面板 799，需要 784）→ 剩余 15 均分
        let ox = tiles_origin_x(799.0);
        assert!((ox - (MARGIN + 7.5)).abs() < 0.01);
        // 面板窄于网格需求（下限 1 列）→ 不出现负偏移
        let ox2 = tiles_origin_x(321.0);
        assert!(ox2 >= MARGIN - 0.01);
    }

    #[test]
    fn clamp_scroll_basic() {
        assert_eq!(clamp_scroll(-5.0, 500.0, 200.0), 0.0);
        assert_eq!(clamp_scroll(100.0, 500.0, 200.0), 100.0);
        assert_eq!(clamp_scroll(999.0, 500.0, 200.0), 300.0);
        assert_eq!(clamp_scroll(999.0, 100.0, 200.0), 0.0, "内容比可视矮");
    }

    #[test]
    fn sb_geom_hidden_when_fits() {
        // 10 行 × 58 = 580 ≤ 一屏 600 → 不画
        assert!(sb_geom(600.0, 58.0, 10, 0.0).is_none());
        // 行数不足一屏（page=10，count=10）
        assert!(sb_geom(600.0, 58.0, 10, 0.0).is_none());
        // 20 行 × 58 = 1160 > 600 → 画
        assert!(sb_geom(600.0, 58.0, 20, 0.0).is_some());
        assert!(sb_geom(0.0, 58.0, 20, 0.0).is_none());
        assert!(sb_geom(600.0, 58.0, 0, 0.0).is_none());
    }

    #[test]
    fn sb_geom_thumb_mapping() {
        // view=600, item=58 → page=10；count=20 → thumb = 600*10/20 = 300
        let g = sb_geom(600.0, 58.0, 20, 0.0).unwrap();
        assert!((g.thumb_len - 300.0).abs() < 0.01);
        assert_eq!(g.thumb_y, 0.0, "顶部");
        // 滚到底（10 行 × 58 = 580px）→ thumb 贴底
        let g = sb_geom(600.0, 58.0, 20, 580.0).unwrap();
        assert!((g.thumb_y - 300.0).abs() < 0.01, "track = 600-300");
        // 半程：top=5 行 / range=10 → 150
        let g = sb_geom(600.0, 58.0, 20, 5.0 * 58.0).unwrap();
        assert!((g.thumb_y - 150.0).abs() < 0.01);
        // 超滚夹取
        let g = sb_geom(600.0, 58.0, 20, 9999.0).unwrap();
        assert!((g.thumb_y - 300.0).abs() < 0.01);
    }

    #[test]
    fn sb_geom_thumb_min_30() {
        // view=300, item=58 → page=5；count=200 → 300*5/200 = 7.5 → 夹到 30
        let g = sb_geom(300.0, 58.0, 200, 0.0).unwrap();
        assert_eq!(g.thumb_len, SB_MIN_THUMB);
    }

    #[test]
    fn sb_jump_centers_clicked_row() {
        // view=600（page=10），count=20：点正中 → center=10 行 → 顶行 = 10-5 = 5 → 290px
        let s = sb_jump(0.0, 300.0, 600.0, 58.0, 20);
        assert!((s - 290.0).abs() < 0.01);
        // 点顶部 → 顶行 0（不越负界）
        assert_eq!(sb_jump(500.0, 0.0, 600.0, 58.0, 20), 0.0);
        // 点底部 → 顶行 = 15 → 870px（range 上限 (20-10)*58）
        let s = sb_jump(0.0, 600.0, 600.0, 58.0, 20);
        assert!((s - 580.0).abs() < 0.01, "夹到 range 上限");
    }

    #[test]
    fn sb_drag_maps_thumb_position() {
        // view=600, count=20 → thumb=300, track=300；thumb 顶在 150 处按下中央（off=150）
        // 拖到 y=300 → thumb 顶 150 → 半程 → 0.5 × range(580) = 290px
        let s = sb_drag(0.0, 150.0, 300.0, 600.0, 58.0, 20);
        assert!((s - 290.0).abs() < 0.01);
        // 往上拖出界 → 夹 0；往下拖出界 → 夹 range
        assert_eq!(sb_drag(290.0, 150.0, 100.0, 600.0, 58.0, 20), 0.0);
        assert!((sb_drag(0.0, 0.0, 9999.0, 600.0, 58.0, 20) - 580.0).abs() < 0.01);
        // 内容不足一屏：原样返回
        assert_eq!(sb_drag(12.0, 0.0, 99.0, 600.0, 58.0, 5), 12.0);
    }

    #[test]
    fn rightbar_tiles_vs_list() {
        let tiles = RightBarLayout::compute(true, RIGHT_X, TOOLBAR_H);
        assert!(tiles.run.is_none(), "图块视图隐藏运行按钮");
        assert!(tiles.admin_check.is_none(), "图块视图隐藏管理员复选框（C# 3958）");
        assert_eq!(tiles.open_dir.x, RIGHT_X + 10.0);
        let list = RightBarLayout::compute(false, RIGHT_X, TOOLBAR_H);
        assert!(list.run.is_some());
        assert_eq!(list.open_dir.x, RIGHT_X + 102.0);
        assert_eq!(list.admin_check.unwrap().x, RIGHT_X + 408.0);
        // 命中：列表视图运行按钮
        let r = list.run.unwrap();
        assert_eq!(list.hit(r.x + 5.0, r.y + 5.0, false), Some(RightTarget::Run));
        assert_eq!(list.hit(list.sort_combo.x + 5.0, list.sort_combo.y + 5.0, false), Some(RightTarget::SortCombo));
        // 弹层展开时优先弹层项
        assert_eq!(list.hit(list.sort_items[2].x + 5.0, list.sort_items[2].y + 5.0, true), Some(RightTarget::SortItem(2)));
        // 弹层展开但点在弹层外：不再命中下拉本体之外的东西（本体仍命中）
        assert_eq!(list.hit(list.open_dir.x + 5.0, list.open_dir.y + 5.0, true), Some(RightTarget::OpenDir));
        // 管理员复选框命中（C# chkAdmin）
        let a = list.admin_check.unwrap();
        assert_eq!(list.hit(a.x + 5.0, a.y + 5.0, false), Some(RightTarget::AdminCheck));
    }

    #[test]
    fn menu_layout_rows_and_hit() {
        let items = vec![
            ("添加新游戏".to_string(), false),
            (String::new(), true),
            ("下载最新版修改器".to_string(), false),
        ];
        let lay = menu_layout(&items, 1084.0, 721.0, 100.0, 200.0);
        assert_eq!(lay.rows.len(), 3);
        // 高度 = 上4 + 24 + 7 + 24 + 下4
        assert!((lay.h - 63.0).abs() < 0.01);
        assert!((lay.rows[0].rect.y - 204.0).abs() < 0.01);
        assert!((lay.rows[2].rect.y - 235.0).abs() < 0.01);
        // 命中：第 2 项；分隔条不可命中
        assert_eq!(lay.hit(lay.x + 10.0, lay.rows[0].rect.y + 10.0), Some(0));
        assert_eq!(lay.hit(lay.x + 10.0, lay.rows[2].rect.y + 10.0), Some(2));
        assert_eq!(lay.hit(lay.x + 10.0, lay.rows[1].rect.y + 3.0), None, "分隔条不可点");
    }

    #[test]
    fn menu_layout_flips_at_edges() {
        let items = vec![("下载最新版修改器".to_string(), false)];
        // 贴近右缘/下缘 → 向左/上翻转
        let lay = menu_layout(&items, 1084.0, 721.0, 1080.0, 715.0);
        assert!(lay.x + lay.w <= 1084.0 + 0.01);
        assert!(lay.y + lay.h <= 721.0 + 0.01);
        // 左上角不越负界
        let lay2 = menu_layout(&items, 1084.0, 721.0, 0.0, 0.0);
        assert!(lay2.x >= 0.0 && lay2.y >= 0.0);
    }

    #[test]
    fn wrap_text_tokens_and_height() {
        // 单行短文本
        let (lines, th, tw) = wrap_text("已下载：abc", 420.0, 13.0);
        assert_eq!(lines, 1);
        assert!((th - 19.0).abs() < 0.01, "1 行 → 1*17+2");
        assert!(tw > 0.0 && tw <= 420.0);
        // 空文本占 1 行
        let (lines, _, _) = wrap_text("", 420.0, 13.0);
        assert_eq!(lines, 1);
        // 两行（\n）
        let (lines, th, _) = wrap_text("第一行\n第二行", 420.0, 13.0);
        assert_eq!(lines, 2);
        assert!((th - 36.0).abs() < 0.01);
        // 超宽英文按词折行：20 个 "word"，窄宽必折
        let long = vec!["word"; 20].join(" ");
        let (lines, _, tw) = wrap_text(&long, 100.0, 13.0);
        assert!(lines > 1);
        assert!(tw <= 100.0 + 0.01, "最宽行夹到 width");
        // CJK 逐字断行：200 个汉字宽 100（每字 13px → 每行 ~7 字）
        let cjk = "游".repeat(200);
        let (lines, _, _) = wrap_text(&cjk, 100.0, 13.0);
        assert!(lines >= 20, "200 字至少折 20 行，实际 {lines}");
    }

    #[test]
    fn modal_layout_geometry() {
        // 单按钮：确定
        let lay = modal_layout("下载完成", false, 1084.0, 721.0);
        assert!(lay.cw >= 300.0);
        assert_eq!(lay.btns.len(), 1);
        // 居中
        assert!(((lay.x + lay.cw / 2.0) - 542.0).abs() < 0.5);
        assert!(((lay.y + lay.ch / 2.0) - 360.5).abs() < 0.5);
        // 关闭钮在右上 (cw-36, 4)
        assert!((lay.close.x - (lay.x + lay.cw - 36.0)).abs() < 0.01);
        assert!((lay.close.y - (lay.y + 4.0)).abs() < 0.01);
        // 图标 (20, 54) 32×32
        assert!((lay.icon.x - (lay.x + 20.0)).abs() < 0.01);
        assert!((lay.icon.y - (lay.y + 54.0)).abs() < 0.01);
        // 双按钮：是（主·左）、否（右），y 一致
        let lay2 = modal_layout("确定要这样做吗？", true, 1084.0, 721.0);
        assert_eq!(lay2.btns.len(), 2);
        assert!((lay2.btns[0].w - 84.0).abs() < 0.01);
        assert!((lay2.btns[1].x - (lay2.btns[0].x + 96.0)).abs() < 0.01);
        assert!((lay2.btns[0].y - lay2.btns[1].y).abs() < 0.01);
        // 按钮在正文之下、对话框之内
        let btn_bottom = lay2.btns[0].y + lay2.btns[0].h;
        assert!(btn_bottom < lay2.y + lay2.ch, "按钮不出框");
        // 长文本撑宽
        let long = "很长的错误消息".repeat(30);
        let lay3 = modal_layout(&long, false, 1084.0, 721.0);
        assert!(lay3.ch > lay.ch, "多行文本更高");
    }

    #[test]
    fn input_layout_geometry() {
        let lay = input_layout(1084.0, 721.0);
        assert!((lay.cw - 400.0).abs() < 0.01);
        assert!((lay.ch - 182.0).abs() < 0.01, "32 标题 + 150 正文");
        // 居中
        assert!(((lay.x + lay.cw / 2.0) - 542.0).abs() < 0.5);
        assert!(((lay.y + lay.ch / 2.0) - 360.5).abs() < 0.5);
        // C# 控件坐标 + 32 标题偏移：title(16,46) hint(16,78) txt(16,104,368×24)
        assert!((lay.title.y - (lay.y + 46.0)).abs() < 0.01);
        assert!((lay.hint.y - (lay.y + 78.0)).abs() < 0.01);
        assert!((lay.txt.y - (lay.y + 104.0)).abs() < 0.01);
        assert!((lay.txt.w - 368.0).abs() < 0.01 && (lay.txt.h - 24.0).abs() < 0.01);
        // 按钮：获取(224,142) 取消(310,142) 74×28，都在框内
        assert!((lay.btn_ok.y - (lay.y + 142.0)).abs() < 0.01);
        assert!((lay.btn_cancel.x - (lay.btn_ok.x + 86.0)).abs() < 0.01);
        assert!(lay.btn_cancel.x + lay.btn_cancel.w < lay.x + lay.cw);
        // 关闭钮右上
        assert!((lay.close.x - (lay.x + lay.cw - 36.0)).abs() < 0.01);
    }

    #[test]
    fn progress_layout_geometry() {
        let lay = progress_layout(1084.0, 721.0);
        assert!((lay.cw - 420.0).abs() < 0.01);
        assert!((lay.ch - 172.0).abs() < 0.01, "32 标题 + 140 正文");
        assert!(((lay.x + lay.cw / 2.0) - 542.0).abs() < 0.5);
        assert!(((lay.y + lay.ch / 2.0) - 360.5).abs() < 0.5);
        // C# body(16,22/48/76) + 32 → label(16,54) bar(16,80,388×12) btn(330,108,74×26)
        assert!((lay.label.y - (lay.y + 54.0)).abs() < 0.01);
        assert!((lay.bar.y - (lay.y + 80.0)).abs() < 0.01);
        assert!((lay.bar.w - 388.0).abs() < 0.01 && (lay.bar.h - 12.0).abs() < 0.01);
        assert!((lay.btn_cancel.y - (lay.y + 108.0)).abs() < 0.01);
        assert!(lay.btn_cancel.bottom() < lay.y + lay.ch, "取消钮不出框");
        assert!((lay.close.x - (lay.x + lay.cw - 36.0)).abs() < 0.01);
    }

    #[test]
    fn paths_layout_geometry() {
        let lay = paths_layout(1084.0, 721.0);
        assert!((lay.cw - 460.0).abs() < 0.01);
        assert!((lay.ch - 292.0).abs() < 0.01, "32 标题 + 260 正文");
        assert!(((lay.x + lay.cw / 2.0) - 542.0).abs() < 0.5);
        assert!(((lay.y + lay.ch / 2.0) - 360.5).abs() < 0.5);
        // C# 客户区坐标 + 32：title(16,44) hint(16,70) txt(16,110,428×120)
        assert!((lay.title.y - (lay.y + 44.0)).abs() < 0.01);
        assert!((lay.hint.y - (lay.y + 70.0)).abs() < 0.01);
        assert!((lay.txt.y - (lay.y + 110.0)).abs() < 0.01);
        assert!((lay.txt.w - 428.0).abs() < 0.01 && (lay.txt.h - 120.0).abs() < 0.01);
        // 按钮：保存并检索(268,246,90×30) 取消(364,246,80×30)，都在框内
        assert!((lay.btn_ok.y - (lay.y + 246.0)).abs() < 0.01);
        assert!((lay.btn_cancel.x - (lay.x + 364.0)).abs() < 0.01);
        assert!(lay.btn_cancel.bottom() <= lay.y + lay.ch);
        assert!((lay.close.x - (lay.x + lay.cw - 36.0)).abs() < 0.01);
        // v0.9.17：浏览...(16,246,90×30) 粘贴(112,246,80×30)，与保存钮同行、不相交
        assert!((lay.btn_browse.x - (lay.x + 16.0)).abs() < 0.01);
        assert!((lay.btn_browse.y - (lay.y + 246.0)).abs() < 0.01);
        assert!((lay.btn_paste.x - (lay.x + 112.0)).abs() < 0.01);
        assert!(lay.btn_browse.x + lay.btn_browse.w <= lay.btn_paste.x);
        assert!(lay.btn_paste.x + lay.btn_paste.w <= lay.btn_ok.x);
    }
}