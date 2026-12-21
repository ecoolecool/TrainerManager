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

/// 命中第 i 个图块（panel_left = RIGHT_X；命中卡与卡之间空隙时返回 None）。
pub fn tile_index_at(panel_left: f32, panel_w: f32, x: f32, y: f32, scroll: f32, count: usize) -> Option<usize> {
    let (cols, cw, ch) = tiles_geom(panel_w);
    let lx = x - panel_left - MARGIN;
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
}

/// 右侧工具栏布局：运行（图块视图隐藏）/ 打开修改器文件夹 / 排序标签+下拉。
pub struct RightBarLayout {
    /// 运行按钮（C# 图块视图隐藏 btnRun，4018 行；None = 不画不命中）。
    pub run: Option<Rect>,
    pub open_dir: Rect,
    pub sort_label: Rect,
    pub sort_combo: Rect,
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
        RightBarLayout { run, open_dir, sort_label, sort_combo, sort_items }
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
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        // 第一张卡中心
        let x = RIGHT_X + MARGIN + cw / 2.0;
        let y = content_top() + MARGIN + ch / 2.0;
        assert_eq!(tile_index_at(RIGHT_X, 800.0, x, y, 0.0, 10), Some(0));
        // 卡右缘外 1px（空隙）不命中
        let gx = RIGHT_X + MARGIN + cw + 1.0;
        assert_eq!(tile_index_at(RIGHT_X, 800.0, gx, y, 0.0, 10), None);
        // 第二列第一行
        let x2 = RIGHT_X + MARGIN + (cw + GAP) + 2.0;
        assert_eq!(tile_index_at(RIGHT_X, 800.0, x2, y, 0.0, 10), Some(1));
        // 滚动后第一行变第二行
        assert_eq!(tile_index_at(RIGHT_X, 800.0, x, y, ch + GAP, 10), Some(cols));
        // 越界
        assert_eq!(tile_index_at(RIGHT_X, 800.0, x, y, 0.0, 0), None);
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
        assert_eq!(tiles.open_dir.x, RIGHT_X + 10.0);
        let list = RightBarLayout::compute(false, RIGHT_X, TOOLBAR_H);
        assert!(list.run.is_some());
        assert_eq!(list.open_dir.x, RIGHT_X + 102.0);
        // 命中：列表视图运行按钮
        let r = list.run.unwrap();
        assert_eq!(list.hit(r.x + 5.0, r.y + 5.0, false), Some(RightTarget::Run));
        assert_eq!(list.hit(list.sort_combo.x + 5.0, list.sort_combo.y + 5.0, false), Some(RightTarget::SortCombo));
        // 弹层展开时优先弹层项
        assert_eq!(list.hit(list.sort_items[2].x + 5.0, list.sort_items[2].y + 5.0, true), Some(RightTarget::SortItem(2)));
        // 弹层展开但点在弹层外：不再命中下拉本体之外的东西（本体仍命中）
        assert_eq!(list.hit(list.open_dir.x + 5.0, list.open_dir.y + 5.0, true), Some(RightTarget::OpenDir));
    }
}