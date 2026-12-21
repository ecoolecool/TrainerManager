//! FLiNG 更新比对与页面解析（C# `FetchFlingInfo` 3159、`FetchFlingFiles` 3223、
//! `GuessExtension` 3248、`CheckUpdates` 3089 的比对部分、`LoadFlingCache` 3035）。
use crate::model::{FlingFile, FlingInfo};
use crate::naming::fling_normalize;
use chrono::{Duration, NaiveDate, NaiveDateTime};
use regex::Regex;

fn epoch_min() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(1970, 1, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap()
}

fn cap1<'t>(re: &Regex, text: &'t str) -> Option<std::borrow::Cow<'t, str>> {
    re.captures(text)
        .and_then(|c| c.get(1).map(|m| m.as_str().into()))
}

/// 解析 WP-JSON 搜索响应，挑出与游戏名最匹配的帖子（C# 评分 100/80/60/40）。
pub fn parse_fling_posts(json: &str, game: &str) -> Option<FlingInfo> {
    let norm_game = fling_normalize(game);
    if norm_game.is_empty() {
        return None;
    }
    let link_re = Regex::new(r#""link":"([^"]+)""#).unwrap();
    let mod_re = Regex::new(r#""modified":"([^"]+)""#).unwrap();
    let title_re = Regex::new(r#""rendered":"((?:[^"\\]|\\.)*)""#).unwrap();

    let mut best: Option<(i32, NaiveDateTime, String)> = None;
    for chunk in json.split("{\"id\":") {
        let Some(link) = cap1(&link_re, chunk) else { continue };
        let Some(title_raw) = cap1(&title_re, chunk) else { continue };
        // C# 标题清洗：\u2019→'、\"→"、去掉 " Trainer"/" trainer"
        let title = title_raw
            .replace("\\u2019", "'")
            .replace("\\\"", "\"")
            .replace(" Trainer", "")
            .replace(" trainer", "");
        let norm_title = fling_normalize(&title);
        if norm_title.is_empty() {
            continue;
        }
        let score = if norm_title == norm_game {
            100
        } else if norm_title.starts_with(&norm_game) {
            80
        } else if norm_game.starts_with(&norm_title) {
            60
        } else if norm_title.contains(&norm_game) || norm_game.contains(&norm_title) {
            40
        } else {
            0
        };
        if score == 0 {
            continue;
        }
        let modified = cap1(&mod_re, chunk)
            .and_then(|m| NaiveDateTime::parse_from_str(&m, "%Y-%m-%dT%H:%M:%S").ok())
            .unwrap_or_else(epoch_min);
        let better = match &best {
            None => true,
            Some((bs, bd, _)) => score > *bs || (score == *bs && modified > *bd),
        };
        if better {
            best = Some((score, modified, link.replace("\\/", "/")));
        }
    }
    best.map(|(_, modified, link)| FlingInfo {
        link,
        has_update: false,
        seen: false,
        modified: Some(modified),
    })
}

/// C# `CheckUpdates`：FLiNG 修改时间晚于本地最新修改时间 2 天以上才算有新版本。
pub fn has_update(fling_modified: NaiveDateTime, local_max: NaiveDateTime) -> bool {
    fling_modified > local_max + Duration::days(2)
}

/// 解析帖子页附件链接（C# `FetchFlingFiles` 的正则与 500 字符日期窗）。
pub fn parse_attachment_links(html: &str) -> Vec<FlingFile> {
    let re =
        Regex::new(r#"<a class="attachment-link" href="([^"]+)"[^>]*title="([^"]*)""#).unwrap();
    let date_re = Regex::new(r"(\d{4})-(\d{2})-(\d{2})").unwrap();
    let mut list = Vec::new();
    for cap in re.captures_iter(html) {
        let url = cap.get(1).map(|m| m.as_str()).unwrap_or("").to_string();
        let title = cap.get(2).map(|m| m.as_str()).unwrap_or("").to_string();
        // C# 取匹配起点起 500 字节窗口找日期
        let start = cap.get(0).map(|m| m.start()).unwrap_or(0);
        let end = std::cmp::min(html.len(), start + 500);
        let window = &html[html.floor_char_boundary(start)..html.floor_char_boundary(end)];
        let date = date_re.captures(window).and_then(|c| {
            NaiveDate::from_ymd_opt(
                c.get(1)?.as_str().parse().ok()?,
                c.get(2)?.as_str().parse().ok()?,
                c.get(3)?.as_str().parse().ok()?,
            )
        });
        list.push(FlingFile { url, title, date });
    }
    list
}

/// 魔数猜扩展名（C# `GuessExtension`，改为对字节切片做纯函数判断）。
pub fn guess_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 2 && bytes[0] == 0x50 && bytes[1] == 0x4B {
        return Some(".zip");
    }
    if bytes.len() >= 4
        && bytes[0] == 0x52
        && bytes[1] == 0x61
        && bytes[2] == 0x72
        && bytes[3] == 0x21
    {
        return Some(".rar");
    }
    if bytes.len() >= 2 && bytes[0] == 0x37 && bytes[1] == 0x7A {
        return Some(".7z");
    }
    if bytes.len() >= 2 && bytes[0] == 0x4D && bytes[1] == 0x5A {
        return Some(".exe");
    }
    None
}

fn parse_fling_date(s: &str) -> Option<NaiveDateTime> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .map(|d| d.and_hms_opt(0, 0, 0).unwrap())
        .or_else(|| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").ok())
}

/// `_fling_updates.txt` 缓存行解析（C# `LoadFlingCache` 3035）。
pub fn parse_fling_cache(text: &str) -> Vec<(String, FlingInfo)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() < 4 {
            continue;
        }
        out.push((
            p[0].to_string(),
            FlingInfo {
                link: p[3].replace("\\/", "/"),
                has_update: p[1] == "1",
                seen: p.len() >= 5 && p[4] == "1",
                modified: parse_fling_date(p[2]),
            },
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"current":0,"max_num_pages":1,"posts":[
    {"id":1,"title":{"rendered":"Hollow Knight Trainer"},"link":"https:\/\/flingtrainer.com\/hk\/","modified":"2026-12-20T10:00:00"},
    {"id":2,"title":{"rendered":"Some Other Trainer"},"link":"https:\/\/flingtrainer.com\/other\/","modified":"2026-12-19T10:00:00"}]}"#;

    #[test]
    fn parse_posts_prefers_exact_title() {
        let fi = parse_fling_posts(SAMPLE, "Hollow Knight").unwrap();
        assert_eq!(fi.link, "https://flingtrainer.com/hk/");
        assert_eq!(
            fi.modified.unwrap().format("%Y-%m-%d").to_string(),
            "2026-12-20"
        );
    }

    #[test]
    fn parse_posts_no_match() {
        assert!(parse_fling_posts(SAMPLE, "Elden Ring").is_none());
        assert!(parse_fling_posts(SAMPLE, "").is_none());
    }

    #[test]
    fn update_threshold_two_days() {
        let local =
            NaiveDateTime::parse_from_str("2026-12-10T00:00:00", "%Y-%m-%dT%H:%M:%S").unwrap();
        let newer =
            NaiveDateTime::parse_from_str("2026-12-20T00:00:00", "%Y-%m-%dT%H:%M:%S").unwrap();
        assert!(has_update(newer, local));
        let close =
            NaiveDateTime::parse_from_str("2026-12-11T00:00:00", "%Y-%m-%dT%H:%M:%S").unwrap();
        assert!(!has_update(close, local));
    }

    #[test]
    fn attachment_links_with_date_window() {
        let html = "<a class=\"attachment-link\" href=\"https://x/trainer.zip\" title=\"HK Trainer 1.0\">\
            <div class=\"meta\">Published 2026-12-20</div></a>";
        let files = parse_attachment_links(html);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].url, "https://x/trainer.zip");
        assert_eq!(
            files[0].date.unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 20).unwrap()
        );
    }

    #[test]
    fn magic_bytes() {
        assert_eq!(guess_extension(b"PK\x03\x04"), Some(".zip"));
        assert_eq!(guess_extension(b"Rar!\x1a"), Some(".rar"));
        assert_eq!(guess_extension(b"7z\xbc\xaf"), Some(".7z"));
        assert_eq!(guess_extension(b"MZ\x90\x00"), Some(".exe"));
        assert_eq!(guess_extension(b"junk"), None);
    }

    #[test]
    fn fling_cache_parse() {
        let text = "Hollow Knight\t1\t2026-12-20\thttps:\\/\\/flingtrainer.com\\/hk\\/\t0\n";
        let rows = parse_fling_cache(text);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].1.has_update);
        assert_eq!(rows[0].1.link, "https://flingtrainer.com/hk/");
    }
}