//! 主窗口顶部工具栏：布局、状态、命中测试（纯逻辑，可单测）。
//! 控件位置对齐 C# v5.33 主工具栏（TrainerManager.cs 619-666）：
//! 搜索(52,14,192) + ✕(221,15,21) + 时间下拉(276,14,102) + 刷新(494) +
//! 目录选择(560) + 游戏修改器更新(650, 蓝色胶囊) + 获取游戏封面(766) + FLiNG主页(872)。
//! v5.32 布局注：排序控件在右侧面板（文件列表视图），随该视图一并实现。
//! v0.7.0：目录选择/游戏修改器更新/获取游戏封面三按钮已接线（各自弹菜单，
//! C# ShowDirOptionsMenu 1825 / ShowUpdateOptionsMenu 1841 / ShowCoverOptionsMenu 1809）。
//! 布局偏差：位置/宽度取 C# 原值（60/84/110/100/78），x 右移 10px（660/776/882）
//! 拉开按钮间距；"游戏修改器更新"7 字需要 110px 宽，不能统一缩窄。
use tm_core::view::DateFilter;

/// 工具栏高度（逻辑像素）。
pub const TOOLBAR_H: f32 = 48.0;

/// 窗口按钮宽度（v0.9.0 自绘 chrome：最小化/最大化/关闭各一枚，右对齐顶栏）。
pub const WINBTN_W: f32 = 46.0;
/// 三枚窗口按钮 + 2px 间隙的总预留宽（右侧工具栏按钮不得越过）。
pub const WINBTN_RESERVE: f32 = WINBTN_W * 3.0 + 2.0;

/// 窗口按钮命中（逻辑坐标；0=最小化 1=最大化/还原 2=关闭；None = 不在按钮上）。
/// 渲染层与消息层共用，杜绝画/点漂移。
pub fn winbtn_hit(x: f32, y: f32, client_w: f32) -> Option<u8> {
    if !(0.0..TOOLBAR_H).contains(&y) {
        return None;
    }
    let x0 = client_w - WINBTN_W * 3.0;
    if x < x0 || x >= client_w {
        return None;
    }
    Some(((x - x0) / WINBTN_W) as u8)
}

const CTRL_H: f32 = 26.0;
const CTRL_Y: f32 = (TOOLBAR_H - CTRL_H) / 2.0;
const ITEM_H: f32 = 28.0;
const DROP_W: f32 = 120.0;

/// 时间下拉选项（C# cmbDate 636；"自定义范围"待日期选择器实现后补第 6 项）。
pub const DATE_OPTIONS: [&str; 5] = ["全部时间", "最近 7 天", "最近 30 天", "最近 90 天", "今年"];

/// DateFilter ↔ 下拉下标（0..=4；自定义范围将来是 5）。
pub fn date_idx(f: DateFilter) -> usize {
    match f {
        DateFilter::All => 0,
        DateFilter::Last7 => 1,
        DateFilter::Last30 => 2,
        DateFilter::Last90 => 3,
        DateFilter::ThisYear => 4,
    }
}

pub fn date_from_idx(i: usize) -> DateFilter {
    match i {
        1 => DateFilter::Last7,
        2 => DateFilter::Last30,
        3 => DateFilter::Last90,
        4 => DateFilter::ThisYear,
        _ => DateFilter::All,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// 工具栏命中目标。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarTarget {
    SearchBox,
    Clear,
    DateCombo,
    DateItem(usize),
    Refresh,
    /// 目录选择（C# btnDirSelect 658 → ShowDirOptionsMenu 弹菜单）
    DirSelect,
    /// 游戏修改器更新（C# btnUpdate 650 → ShowUpdateOptionsMenu 弹菜单）
    Update,
    /// 获取游戏封面（C# btnCover 766 → ShowCoverOptionsMenu 弹菜单）
    Cover,
    Fling,
}

/// 工具栏动作（app 层据此改状态/干活）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarAction {
    None,
    FocusSearch,
    UnfocusSearch,
    Clear,
    ToggleDate,
    PickDate(usize),
    Refresh,
    /// 弹"目录选择"菜单（C# ShowDirOptionsMenu 1825：游戏安装目录/修改器存放目录）
    DirMenu,
    /// 弹"游戏修改器更新"菜单（C# ShowUpdateOptionsMenu 1841）
    UpdateMenu,
    /// 弹"获取游戏封面"菜单（C# ShowCoverOptionsMenu 1809）
    CoverMenu,
    OpenFling,
}

/// 布局：按逻辑客户区宽度算出各控件矩形（渲染与命中测试共用同一份，杜绝漂移）。
pub struct ToolbarLayout {
    pub search_box: Rect,
    pub clear_btn: Rect,
    pub date_combo: Rect,
    /// 时间下拉展开时的选项矩形（x/y 同下拉框，逐项往下排）。
    pub date_items: Vec<Rect>,
    pub refresh: Option<Rect>,
    pub dir_select: Option<Rect>,
    pub update: Option<Rect>,
    pub cover: Option<Rect>,
    pub fling: Option<Rect>,
}

impl ToolbarLayout {
    pub fn compute(client_w: f32) -> ToolbarLayout {
        // 搜索框（C# 620：x=52 w=192）
        let search_box = Rect::new(52.0, CTRL_Y, 192.0, CTRL_H);
        // ✕ 清除按钮（C# 623：221,15,21,21，位于搜索框内部右侧）
        let clear_btn = Rect::new(221.0, CTRL_Y + 2.0, 21.0, 21.0);
        // 时间下拉（C# 635：276,14,102）
        let date_combo = Rect::new(276.0, CTRL_Y, 102.0, CTRL_H);
        let date_items = DATE_OPTIONS
            .iter()
            .enumerate()
            .map(|(i, _)| Rect::new(date_combo.x, TOOLBAR_H + i as f32 * ITEM_H, DROP_W, ITEM_H))
            .collect();
        // 刷新（C# 654：494,13,60）
        let refresh = btn_rect(494.0, 60.0, client_w);
        // 目录选择（C# 658：560,13,84）
        let dir_select = btn_rect(580.0, 84.0, client_w);
        // 游戏修改器更新（C# 655：650,13,110，蓝色胶囊 primary）
        let update = btn_rect(660.0, 110.0, client_w);
        // 获取游戏封面（C# 659：766,13,100）
        let cover = btn_rect(776.0, 100.0, client_w);
        // FLiNG 主页（C# 662：872,13,78）——窗口太窄时不画也不命中
        let fling = btn_rect(882.0, 78.0, client_w);
        ToolbarLayout { search_box, clear_btn, date_combo, date_items, refresh, dir_select, update, cover, fling }
    }

    /// 命中测试：先判下拉弹层（若在展开态由调用方传入 items），再判工具栏本体。
    pub fn hit(&self, x: f32, y: f32, date_open: bool) -> Option<ToolbarTarget> {
        if date_open {
            for (i, r) in self.date_items.iter().enumerate() {
                if r.contains(x, y) {
                    return Some(ToolbarTarget::DateItem(i));
                }
            }
            // 弹层展开时点其他位置 = 关弹层（本体内控件仍可点）
        }
        if self.clear_btn.contains(x, y) {
            return Some(ToolbarTarget::Clear);
        }
        if self.search_box.contains(x, y) {
            return Some(ToolbarTarget::SearchBox);
        }
        if self.date_combo.contains(x, y) {
            return Some(ToolbarTarget::DateCombo);
        }
        if let Some(r) = &self.refresh {
            if r.contains(x, y) {
                return Some(ToolbarTarget::Refresh);
            }
        }
        if let Some(r) = &self.dir_select {
            if r.contains(x, y) {
                return Some(ToolbarTarget::DirSelect);
            }
        }
        if let Some(r) = &self.update {
            if r.contains(x, y) {
                return Some(ToolbarTarget::Update);
            }
        }
        if let Some(r) = &self.cover {
            if r.contains(x, y) {
                return Some(ToolbarTarget::Cover);
            }
        }
        if let Some(r) = &self.fling {
            if r.contains(x, y) {
                return Some(ToolbarTarget::Fling);
            }
        }
        None
    }
}

/// 固定 x/宽按钮；超出客户区（右侧为窗口按钮预留 WINBTN_RESERVE）返回 None（不画不命中）。
fn btn_rect(x: f32, w: f32, client_w: f32) -> Option<Rect> {
    if x + w > client_w - WINBTN_RESERVE {
        None
    } else {
        Some(Rect::new(x, CTRL_Y, w, CTRL_H))
    }
}

/// 工具栏交互状态（app 持有；渲染层只读快照）。
#[derive(Clone, Debug)]
pub struct ToolbarState {
    pub query: String,
    pub date: DateFilter,
    /// 搜索框获得焦点（可输入；回车/点击别处/ Esc 失焦）。
    pub focus_search: bool,
    /// 时间下拉展开。
    pub date_open: bool,
    /// 光标可见（200ms 定时器翻转做闪烁）。
    pub caret_on: bool,
}

impl Default for ToolbarState {
    fn default() -> Self {
        ToolbarState {
            query: String::new(),
            date: DateFilter::All,
            focus_search: false,
            date_open: false,
            caret_on: true,
        }
    }
}

impl ToolbarState {
    /// 点击工具栏目标（x,y 逻辑坐标，client_w 用于重算布局）。
    pub fn click(&mut self, t: ToolbarTarget) -> ToolbarAction {
        match t {
            ToolbarTarget::SearchBox => {
                self.focus_search = true;
                ToolbarAction::FocusSearch
            }
            ToolbarTarget::Clear => {
                self.query.clear();
                ToolbarAction::Clear
            }
            ToolbarTarget::DateCombo => {
                self.date_open = !self.date_open;
                ToolbarAction::ToggleDate
            }
            ToolbarTarget::DateItem(i) => {
                self.date = date_from_idx(i);
                self.date_open = false;
                ToolbarAction::PickDate(i)
            }
            ToolbarTarget::Refresh => ToolbarAction::Refresh,
            ToolbarTarget::DirSelect => ToolbarAction::DirMenu,
            ToolbarTarget::Update => ToolbarAction::UpdateMenu,
            ToolbarTarget::Cover => ToolbarAction::CoverMenu,
            ToolbarTarget::Fling => ToolbarAction::OpenFling,
        }
    }

    /// 点击空白处：关下拉、搜索框失焦。返回是否消费了本次点击。
    pub fn click_outside(&mut self) -> bool {
        let consumed = self.date_open || self.focus_search;
        self.date_open = false;
        self.focus_search = false;
        consumed
    }

    /// 键盘输入（WM_CHAR 的字符；仅搜索框聚焦且下拉收起时生效）。
    pub fn on_char(&mut self, c: char) -> bool {
        if !self.focus_search || self.date_open {
            return false;
        }
        if c == '\r' || c == '\n' || c.is_control() {
            return false;
        }
        self.query.push(c);
        true
    }

    /// v0.9.25 Ctrl+V 粘贴：把剪贴板文本追加进搜索框（剥掉换行与控制符；
    /// 仅搜索框聚焦且下拉收起时生效）。返回是否插入了内容。
    pub fn paste(&mut self, text: &str) -> bool {
        if !self.focus_search || self.date_open {
            return false;
        }
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        // v0.9.26 尾部空白清理：复制源常带尾随空格/换行，原样粘会多个空格
        let clean = clean.trim_end().to_string();
        if clean.is_empty() {
            return false;
        }
        self.query.push_str(&clean);
        true
    }

    /// 特殊键（WM_KEYDOWN 虚拟键码）。返回是否消费。
    /// VK_BACK=0x08 VK_ESCAPE=0x1B VK_RETURN=0x0D
    pub fn on_key(&mut self, vk: u32) -> bool {
        match vk {
            0x1B => {
                if self.date_open {
                    self.date_open = false;
                } else if self.focus_search {
                    self.focus_search = false;
                } else {
                    return false;
                }
                true
            }
            0x0D => {
                // 回车：下拉展开时选中当前无高亮，直接收起（与 C# 下拉行为近似）
                if self.date_open {
                    self.date_open = false;
                    true
                } else {
                    false
                }
            }
            0x08 => {
                // 退格：有内容才消费（空缓冲不吞键，保持 C# TextBox 手感）
                if self.focus_search && !self.date_open && !self.query.is_empty() {
                    self.query.pop();
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    /// 光标闪烁（定时器翻转）。
    pub fn toggle_caret(&mut self) {
        self.caret_on = !self.caret_on;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_strips_control_chars_when_focused() {
        let mut st = ToolbarState::default();
        // 未聚焦不生效
        assert!(!st.paste("abc"));
        st.focus_search = true;
        // 换行/控制符剥掉、尾部空白清理，正文追加
        assert!(st.paste("ab\r\ncd\te "));
        assert_eq!(st.query, "abcde");
        // 下拉展开时不生效
        st.date_open = true;
        assert!(!st.paste("x"));
        assert_eq!(st.query, "abcde");
    }

    #[test]
    fn layout_matches_csharp_positions() {
        let l = ToolbarLayout::compute(1100.0);
        assert_eq!(l.search_box, Rect::new(52.0, 11.0, 192.0, 26.0));
        assert_eq!(l.clear_btn, Rect::new(221.0, 13.0, 21.0, 21.0));
        assert_eq!(l.date_combo, Rect::new(276.0, 11.0, 102.0, 26.0));
        assert_eq!(l.date_items.len(), 5);
        assert!(l.refresh.is_some() && l.dir_select.is_some() && l.fling.is_some());
        // v0.7.0 三菜单按钮：C# 原宽（110/100/78），x 右移 10px 拉开间距
        assert_eq!(l.update, Some(Rect::new(660.0, 11.0, 110.0, 26.0)));
        assert_eq!(l.cover, Some(Rect::new(776.0, 11.0, 100.0, 26.0)));
        assert_eq!(l.fling, Some(Rect::new(882.0, 11.0, 78.0, 26.0)));
    }

    #[test]
    fn narrow_window_hides_right_buttons() {
        // v0.9.0：右侧为窗口按钮预留 140px，按钮逐个提前隐藏
        let l = ToolbarLayout::compute(900.0);
        assert!(l.fling.is_none(), "900px 宽时 FLiNG(882+78) 放不下");
        assert!(l.update.is_none() && l.cover.is_none(), "900px 宽时更新/封面按钮让位窗口按钮");
        assert!(l.dir_select.is_some(), "目录选择(580+84)仍放得下");
        let l = ToolbarLayout::compute(1000.0);
        assert!(l.refresh.is_some());
        assert!(l.update.is_some() && l.cover.is_none(), "1000px 宽时封面(776+100)让位");
    }

    #[test]
    fn winbtn_hit_zones() {
        let w = 1100.0;
        // 从右往左三枚 46px：最小化 [962,1008) / 最大化 [1008,1054) / 关闭 [1054,1100)
        assert_eq!(winbtn_hit(1099.0, 10.0, w), Some(2));
        assert_eq!(winbtn_hit(1054.0, 10.0, w), Some(2), "关闭区左边界");
        assert_eq!(winbtn_hit(1030.0, 10.0, w), Some(1));
        assert_eq!(winbtn_hit(1008.0, 10.0, w), Some(1), "最大化区左边界");
        assert_eq!(winbtn_hit(985.0, 10.0, w), Some(0));
        assert_eq!(winbtn_hit(962.0, 10.0, w), Some(0), "最小化区左边界");
        assert_eq!(winbtn_hit(961.0, 10.0, w), None, "按钮左侧 1px 不算");
        assert_eq!(winbtn_hit(1000.0, 60.0, w), None, "工具栏以下不算");
        assert_eq!(winbtn_hit(1100.0 + 1.0, 10.0, w), None, "客户区外不算");
    }

    #[test]
    fn hit_test_precedence() {
        let l = ToolbarLayout::compute(1100.0);
        // ✕ 在搜索框内部，必须优先命中 Clear
        assert_eq!(l.hit(230.0, 20.0, false), Some(ToolbarTarget::Clear));
        assert_eq!(l.hit(100.0, 20.0, false), Some(ToolbarTarget::SearchBox));
        assert_eq!(l.hit(300.0, 20.0, false), Some(ToolbarTarget::DateCombo));
        assert_eq!(l.hit(520.0, 20.0, false), Some(ToolbarTarget::Refresh));
        assert_eq!(l.hit(600.0, 20.0, false), Some(ToolbarTarget::DirSelect));
        assert_eq!(l.hit(690.0, 20.0, false), Some(ToolbarTarget::Update));
        assert_eq!(l.hit(800.0, 20.0, false), Some(ToolbarTarget::Cover));
        assert_eq!(l.hit(900.0, 20.0, false), Some(ToolbarTarget::Fling));
        assert_eq!(l.hit(700.0, 400.0, false), None);
    }

    #[test]
    fn dropdown_hit_and_outside_close() {
        let mut st = ToolbarState::default();
        let l = ToolbarLayout::compute(1100.0);
        st.click(ToolbarTarget::DateCombo);
        assert!(st.date_open);
        // 弹层项 0: y 48..76；项 1: 76..104；项 2: 104..132
        assert_eq!(l.hit(300.0, 110.0, st.date_open), Some(ToolbarTarget::DateItem(2)));
        st.click(ToolbarTarget::DateItem(2));
        assert!(!st.date_open);
        assert_eq!(st.date, DateFilter::Last30);
    }

    #[test]
    fn query_typing_backspace_clear() {
        let mut st = ToolbarState::default();
        assert!(!st.on_char('a'), "未聚焦不能输入");
        st.click(ToolbarTarget::SearchBox);
        assert!(st.on_char('星'));
        assert!(st.on_char('露'));
        assert_eq!(st.query, "星露");
        assert!(st.on_key(0x08));
        assert_eq!(st.query, "星");
        st.click(ToolbarTarget::Clear);
        assert!(st.query.is_empty());
        assert!(!st.on_key(0x08), "空缓冲退格不消费");
    }

    #[test]
    fn escape_closes_dropdown_then_unfocuses() {
        let mut st = ToolbarState::default();
        st.click(ToolbarTarget::SearchBox);
        st.click(ToolbarTarget::DateCombo);
        assert!(st.on_key(0x1B) && !st.date_open && st.focus_search);
        assert!(st.on_key(0x1B) && !st.focus_search);
        assert!(!st.on_key(0x1B), "再按 Esc 无事可做");
    }

    #[test]
    fn date_idx_roundtrip() {
        for i in 0..5 {
            assert_eq!(date_idx(date_from_idx(i)), i);
        }
    }
}