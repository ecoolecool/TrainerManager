//! 新增/更新徽章 7 天有效期（C# `LoadRecentMarks` 513 / `MarkRecent` 541）。
//! 过期规则与 C# 一致：`(now - date).TotalDays <= 7`（未来日期同样视为有效）。
use crate::model::BadgeKind;
use chrono::NaiveDate;
use std::collections::BTreeMap;

pub fn parse_date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// 7 天内有效。
pub fn is_fresh(date: NaiveDate, today: NaiveDate) -> bool {
    (today - date).num_days() <= 7
}

/// 解析 `_recent_marks.txt` 行格式：`game\tkind\t yyyy-MM-dd`。
pub fn parse_marks(text: &str) -> BTreeMap<String, (BadgeKind, NaiveDate)> {
    let mut map = BTreeMap::new();
    let text = crate::naming::strip_bom(text);
    for line in text.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() < 3 {
            continue;
        }
        if let (Some(kind), Some(d)) = (BadgeKind::parse(p[1]), parse_date(p[2])) {
            map.insert(p[0].to_string(), (kind, d));
        }
    }
    map
}

/// 渲染为行格式（与 C# `SaveRecentMarks` 对齐）。
pub fn render_marks(map: &BTreeMap<String, (BadgeKind, NaiveDate)>) -> String {
    map.iter()
        .map(|(g, (k, d))| format!("{}\t{}\t{}", g, k.as_str(), d.format("%Y-%m-%d")))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freshness_seven_days() {
        let today = parse_date("2026-12-21").unwrap();
        assert!(is_fresh(parse_date("2026-12-14").unwrap(), today)); // 7 天
        assert!(!is_fresh(parse_date("2026-12-13").unwrap(), today)); // 8 天
        assert!(is_fresh(parse_date("2026-12-25").unwrap(), today)); // 未来也有效
    }

    #[test]
    fn parse_and_render_roundtrip() {
        let text = "Hollow Knight\tnew\t2026-12-20\nbad-line\told\t2026-01-01\n";
        let map = parse_marks(text);
        assert_eq!(map.len(), 1);
        assert_eq!(map["Hollow Knight"], (BadgeKind::New, parse_date("2026-12-20").unwrap()));
        let out = render_marks(&map);
        assert_eq!(out, "Hollow Knight\tnew\t2026-12-20");
    }
}