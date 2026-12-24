//! 视图筛选/排序纯逻辑（C# `ApplyFilter` 3800、游戏列表排序比较器 3851-3869）。
//! 严格对齐 v5.33 行为：
//! - 搜索词 `Trim().ToLowerInvariant()`，对游戏名或修改器文件名做小写子串匹配；
//! - 时间筛选：文件修改时间 ∈ [from, now+1d]，`from` 由下拉选项决定；
//! - 游戏顺序：已安装且有 7 天内新标记 → 已安装 → 有未读更新 → 没搜到游戏信息的 → 名称
//!   （OrdinalIgnoreCase，v5.32 修正：未安装的游戏不置顶；
//!   v0.9.29 追加：没搜到游戏信息（无封面且无中文名）的未安装游戏紧跟已安装组之后）。
use std::cmp::Ordering;

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime};

/// 时间下拉（C# cmbDate 636；"自定义范围"暂不实现——需要日期选择器，随文件列表视图一并接）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum DateFilter {
    #[default]
    All,
    Last7,
    Last30,
    Last90,
    ThisYear,
}

impl DateFilter {
    /// C# 3803-3811：返回 `from`（None = MinValue 即不限制）。
    pub fn from_at(&self, now: DateTime<Local>) -> Option<NaiveDateTime> {
        match self {
            DateFilter::All => None,
            DateFilter::Last7 => Some((now - chrono::Duration::days(7)).naive_local()),
            DateFilter::Last30 => Some((now - chrono::Duration::days(30)).naive_local()),
            DateFilter::Last90 => Some((now - chrono::Duration::days(90)).naive_local()),
            DateFilter::ThisYear => NaiveDate::from_ymd_opt(now.year(), 1, 1)
                .map(|d| d.and_hms_opt(0, 0, 0).unwrap()),
        }
    }
}

use chrono::Datelike;

/// 单个修改器文件（筛选的最小粒度，对齐 C# `Entry`）。
#[derive(Clone)]
pub struct FileEntry {
    pub name: String,
    pub size: u64,
    pub modified: NaiveDateTime,
}

/// 一行（一个游戏目录）参与筛选所需的最小字段。
pub struct ViewRow<'a> {
    pub game: &'a str,
    /// 中文名（参与搜索匹配，对应 C# 里中文文件名的角色；可为 None）。
    pub cn: Option<&'a str>,
    pub files: &'a [FileEntry],
}

/// 一个游戏的筛选结果。
pub struct RowMatch {
    /// 原行下标。
    pub idx: usize,
    /// 命中的文件数（C# `counts[game]`，状态栏与 "(n)" 计数用）。
    pub matched: usize,
}

/// C# `ApplyFilter` 3814-3822：按搜索词 + 时间范围过滤文件级条目，按游戏汇总。
/// `to` 恒为 now+1d（C# 3811 只在自定义范围时设置；固定加上覆盖当天）。
pub fn filter_rows<'a>(
    rows: &[ViewRow<'a>],
    query: &str,
    date: DateFilter,
    now: DateTime<Local>,
) -> Vec<RowMatch> {
    let q = query.trim().to_lowercase();
    let from = date.from_at(now);
    let to = (now + chrono::Duration::days(1)).naive_local();
    let mut out = Vec::new();
    for (idx, row) in rows.iter().enumerate() {
        let mut matched = 0usize;
        for f in row.files {
            if let Some(from) = from {
                if f.modified < from || f.modified > to {
                    continue;
                }
            }
            if !q.is_empty() {
                let hit_name = f.name.to_lowercase().contains(&q);
                let hit_game = row.game.to_lowercase().contains(&q);
                let hit_cn = row.cn.is_some_and(|c| c.to_lowercase().contains(&q));
                // C# 按"文件名或游戏名"匹配；Rust 侧文件名可能是英文原名，
                // 中文名映射（cn）也纳入同等地位。
                if !(hit_name || hit_game || hit_cn) {
                    continue;
                }
            }
            matched += 1;
        }
        if matched > 0 {
            out.push(RowMatch { idx, matched });
        }
    }
    out
}

/// 文件列表排序方式（C# cmbSort 649；默认下标 1 = 按时间降序）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SortMode {
    Name,
    #[default]
    TimeDesc,
    TimeAsc,
    SizeDesc,
}

/// 排序下拉选项文本（对齐 C# cmbSort.Items）。
pub const SORT_OPTIONS: [&str; 4] = ["按名称", "按时间降序", "按时间升序", "按大小降序"];

pub fn sort_idx(mode: SortMode) -> usize {
    match mode {
        SortMode::Name => 0,
        SortMode::TimeDesc => 1,
        SortMode::TimeAsc => 2,
        SortMode::SizeDesc => 3,
    }
}

pub fn sort_mode_from_idx(i: usize) -> SortMode {
    match i {
        1 => SortMode::TimeDesc,
        2 => SortMode::TimeAsc,
        3 => SortMode::SizeDesc,
        _ => SortMode::Name,
    }
}

/// C# ApplyFilter 3824-3830：对扁平文件条目按排序方式原地排序。
/// 名称 = OrdinalIgnoreCase（用 lowercase 比较等价对齐）；时间/大小按降序或升序。
pub fn sort_files(entries: &mut [FileEntry], mode: SortMode) {
    match mode {
        SortMode::Name => {
            entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        }
        SortMode::TimeDesc => {
            entries.sort_by(|a, b| b.modified.cmp(&a.modified));
        }
        SortMode::TimeAsc => {
            entries.sort_by(|a, b| a.modified.cmp(&b.modified));
        }
        SortMode::SizeDesc => {
            entries.sort_by(|a, b| b.size.cmp(&a.size));
        }
    }
}

/// C# ShowFiles 3912-3927 的 latestTrainerPaths 判定：
/// 同一游戏有 ≥2 个修改器、且该文件修改时间等于全组最新 → 名称列画绿色"新"徽章。
/// 注意 C# 的分组计数/最新时间基于**未过滤**的全部条目（gc/gt 在筛选前统计）。
pub fn is_latest_of_game(file_count: usize, modified: NaiveDateTime, group_max: NaiveDateTime) -> bool {
    file_count >= 2 && modified == group_max
}

/// 排序游戏所需的判定输入（全部由上层闭包/映射提供）。
pub struct GameOrderInfo<'a> {
    pub game: &'a str,
    /// 已安装（Steam/Epic/PC 检出）。
    pub installed: bool,
    /// 7 天内的新/更标记（C# `GetRecentMark(...) != null`，过期视为无）。
    pub has_fresh_mark: bool,
    /// 有未读更新（C# `fa.HasUpdate && !fa.Seen`）。
    pub has_unseen_update: bool,
    /// 搜到了游戏信息（有封面或有中文名）。v0.9.29：无信息的未安装游戏
    /// 排在已安装之后、其余（有信息的）未安装游戏之前。
    pub has_info: bool,
}

/// C# 3851-3869 游戏列表排序比较器（v0.9.28 追加第 4 条，v0.9.29 调整方向）：
/// 1. 已安装且有新标记的置顶；2. 已安装的靠前；3. 有未读更新的靠前；
/// 4. 没搜到游戏信息（无封面且无中文名）的未安装游戏紧跟已安装组之后；
/// 5. 名称（忽略大小写）。
pub fn game_order_cmp(a: &GameOrderInfo, b: &GameOrderInfo) -> Ordering {
    let ma = a.has_fresh_mark && a.installed;
    let mb = b.has_fresh_mark && b.installed;
    if ma != mb {
        return if ma { Ordering::Less } else { Ordering::Greater };
    }
    if a.installed != b.installed {
        return if a.installed { Ordering::Less } else { Ordering::Greater };
    }
    if a.has_unseen_update != b.has_unseen_update {
        return if a.has_unseen_update { Ordering::Less } else { Ordering::Greater };
    }
    if a.has_info != b.has_info {
        return if a.has_info { Ordering::Greater } else { Ordering::Less };
    }
    a.game
        .to_lowercase()
        .cmp(&b.game.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn dt(y: i32, m: u32, d: u32, h: u32, mi: u32) -> NaiveDateTime {
        Utc.with_ymd_and_hms(y, m, d, h, mi, 0).unwrap().naive_local()
    }
    fn now() -> DateTime<Local> {
        // 直接构造本地时间（测试机时区固定，无 DST 歧义；earliest 兜底）
        Local.from_local_datetime(&dt(2026, 6, 15, 12, 0)).earliest().unwrap()
    }

    #[test]
    fn date_filter_from_bounds() {
        let n = now();
        assert!(DateFilter::All.from_at(n).is_none());
        assert_eq!(DateFilter::Last7.from_at(n).unwrap(), dt(2026, 6, 8, 12, 0));
        assert_eq!(DateFilter::Last30.from_at(n).unwrap(), dt(2026, 5, 16, 12, 0));
        assert_eq!(DateFilter::Last90.from_at(n).unwrap(), dt(2026, 3, 17, 12, 0));
        assert_eq!(DateFilter::ThisYear.from_at(n).unwrap(), dt(2026, 1, 1, 0, 0));
    }

    #[test]
    fn search_matches_game_or_file_case_insensitive() {
        let f1 = [FileEntry { name: "Elden Ring v1.12.exe".into(), size: 1, modified: dt(2026, 6, 1, 10, 0) }];
        let f2 = [FileEntry { name: "StardewTrainer.exe".into(), size: 1, modified: dt(2026, 6, 1, 10, 0) }];
        let rows = vec![
            ViewRow { game: "Elden Ring", cn: Some("艾尔登法环"), files: &f1 },
            ViewRow { game: "Stardew Valley", cn: Some("星露谷物语"), files: &f2 },
        ];
        let r = filter_rows(&rows, "  elden  ", DateFilter::All, now());
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].idx, 0);
        // 中文名命中
        let r = filter_rows(&rows, "星露谷", DateFilter::All, now());
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].idx, 1);
        // 无命中
        assert!(filter_rows(&rows, "不存在", DateFilter::All, now()).is_empty());
    }

    #[test]
    fn date_filter_keeps_and_counts() {
        let fs = [
            FileEntry { name: "old".into(), size: 1, modified: dt(2025, 1, 1, 10, 0) },
            FileEntry { name: "new".into(), size: 1, modified: dt(2026, 6, 10, 10, 0) },
        ];
        let rows = vec![ViewRow { game: "G", cn: None, files: &fs }];
        let r = filter_rows(&rows, "", DateFilter::Last30, now());
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].matched, 1, "只统计范围内的文件");
    }

    #[test]
    fn future_files_bounded_by_now_plus_1d() {
        // C# to = Now.AddDays(1)：明天之后的文件被排除
        let fs = [FileEntry { name: "far".into(), size: 1, modified: dt(2027, 1, 1, 10, 0) }];
        let rows = vec![ViewRow { game: "G", cn: None, files: &fs }];
        assert!(filter_rows(&rows, "", DateFilter::Last7, now()).is_empty());
    }

    fn fe(name: &str, size: u64, day: u32) -> FileEntry {
        FileEntry {
            name: name.to_string(),
            size,
            modified: now().date_naive().and_hms_opt(0, 0, 0).unwrap()
                + chrono::Duration::days(day as i64),
        }
    }

    #[test]
    fn sort_modes_match_csharp() {
        let mut v = vec![
            fe("zeta", 10, 1),
            fe("alpha", 30, 3),
            fe("Beta", 20, 2),
        ];
        sort_files(&mut v, SortMode::Name);
        assert_eq!(v.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["alpha", "Beta", "zeta"]);
        sort_files(&mut v, SortMode::TimeDesc);
        assert_eq!(v.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["alpha", "Beta", "zeta"]);
        sort_files(&mut v, SortMode::TimeAsc);
        assert_eq!(v.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["zeta", "Beta", "alpha"]);
        sort_files(&mut v, SortMode::SizeDesc);
        assert_eq!(v.iter().map(|e| e.size).collect::<Vec<_>>(), [30, 20, 10]);
    }

    #[test]
    fn sort_idx_roundtrip() {
        for i in 0..4 {
            assert_eq!(sort_idx(sort_mode_from_idx(i)), i);
        }
        assert_eq!(SortMode::default(), SortMode::TimeDesc);
    }

    #[test]
    fn latest_flag_needs_two_files_and_max() {
        let m = now().naive_local();
        // 单文件不标"新"；≥2 文件且时间等于组内最新才标
        assert!(!is_latest_of_game(1, m, m));
        assert!(is_latest_of_game(2, m, m));
        let older = m - chrono::Duration::days(1);
        assert!(!is_latest_of_game(3, older, m));
    }

    #[test]
    fn game_order_matches_csharp_comparator() {
        use GameOrderInfo as G;
        let a = G { game: "Alpha", installed: true, has_fresh_mark: true, has_unseen_update: false, has_info: true };
        let b = G { game: "Beta", installed: true, has_fresh_mark: false, has_unseen_update: true, has_info: true };
        let c = G { game: "Gamma", installed: false, has_fresh_mark: true, has_unseen_update: false, has_info: true };
        let d = G { game: "delta", installed: true, has_fresh_mark: false, has_unseen_update: false, has_info: true };
        let mut v = vec![&b, &c, &d, &a];
        v.sort_by(|x, y| game_order_cmp(x, y));
        // a(装+新标记) < b(装有更新) < d(装) < c(未安装即使有新标记也不置顶)
        assert_eq!(v.iter().map(|g| g.game).collect::<Vec<_>>(), ["Alpha", "Beta", "delta", "Gamma"]);
    }

    #[test]
    fn game_without_info_sits_right_after_installed() {
        // v0.9.29：没搜到游戏信息（无封面且无中文名）的未安装游戏
        // 位于已安装游戏之后、有信息的未安装游戏之前；已安装优先规则不变。
        use GameOrderInfo as G;
        let installed_no_info = G { game: "InstalledJunk", installed: true, has_fresh_mark: false, has_unseen_update: false, has_info: false };
        let uninstalled_info = G { game: "Zeta Known", installed: false, has_fresh_mark: false, has_unseen_update: false, has_info: true };
        let uninstalled_no_info = G { game: "GTA6 Vodka", installed: false, has_fresh_mark: false, has_unseen_update: false, has_info: false };
        let mut v = vec![&uninstalled_no_info, &uninstalled_info, &installed_no_info];
        v.sort_by(|x, y| game_order_cmp(x, y));
        assert_eq!(
            v.iter().map(|g| g.game).collect::<Vec<_>>(),
            ["InstalledJunk", "GTA6 Vodka", "Zeta Known"]
        );
        // 有未读更新仍然优先于无信息判断
        let upd_no_info = G { game: "upd", installed: false, has_fresh_mark: false, has_unseen_update: true, has_info: false };
        let info_no_upd = G { game: "info", installed: false, has_fresh_mark: false, has_unseen_update: false, has_info: true };
        let mut v2 = vec![&info_no_upd, &upd_no_info];
        v2.sort_by(|x, y| game_order_cmp(x, y));
        assert_eq!(v2.iter().map(|g| g.game).collect::<Vec<_>>(), ["upd", "info"]);
    }
}