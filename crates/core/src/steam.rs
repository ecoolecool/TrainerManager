//! Steam 搜索响应解析与候选选优（C# `SteamSearchAppId` 2359、`SteamSearchAppIdStoreApi` 2373、
//! `SteamSearchAppIdStore` 2394）。HTTP 由上层 `plugin_api::Fetcher` 注入，本模块只做纯解析。
use crate::matching::{clean_html_title, pick_best, unescape_json_string};
use crate::naming::has_cjk;
use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamCandidate {
    pub appid: String,
    /// 已清洗（JSON 反转义 / HTML 实体）的显示名。
    pub name: String,
}

/// 社区搜索接口：`{"appid":"236850","name":"Hollow Knight"}`。
pub fn parse_community_search(json: &str) -> Vec<SteamCandidate> {
    let re = Regex::new(r#"\{"appid":"(\d+)","name":"((?:[^"\\]|\\.)*)""#).unwrap();
    re.captures_iter(json)
        .filter_map(|c| {
            Some(SteamCandidate {
                appid: c.get(1)?.as_str().to_string(),
                name: unescape_json_string(c.get(2)?.as_str()),
            })
        })
        .collect()
}

/// 商店搜索 JSON 接口（name 在 id 前面，分组顺序与社区接口相反）。
pub fn parse_storesearch(json: &str) -> Vec<SteamCandidate> {
    let re = Regex::new(r#""name":"((?:[^"\\]|\\.)*)","id":(\d+)"#).unwrap();
    re.captures_iter(json)
        .filter_map(|c| {
            Some(SteamCandidate {
                name: unescape_json_string(c.get(1)?.as_str()),
                appid: c.get(2)?.as_str().to_string(),
            })
        })
        .collect()
}

/// 商店搜索 HTML 页：只在 `search_resultsRows` 区域内取 app 链接（C# 2402 的坑）。
pub fn parse_store_html(html: &str) -> Vec<SteamCandidate> {
    let idx = match html.find("search_resultsRows") {
        Some(i) => i,
        None => return Vec::new(),
    };
    let sub = &html[idx..];
    let re = Regex::new(r#"href="https://store\.steampowered\.com/app/(\d+)/[^"]*"[^>]*>"#).unwrap();
    let title_re = Regex::new(r#"<span class="title">([^<]*)</span>"#).unwrap();
    let mut out = Vec::new();
    for c in re.captures_iter(sub) {
        // 在 <a ...> 到下一个 </a> 之间找 title（regex 不支持 lookahead，改手动切片）
        let body_start = c.get(0).unwrap().end();
        let body_end = sub[body_start..]
            .find("</a>")
            .map(|p| body_start + p)
            .unwrap_or(sub.len());
        if let Some(t) = title_re.captures(&sub[body_start..body_end]).and_then(|t| t.get(1)) {
            out.push(SteamCandidate {
                appid: c.get(1).unwrap().as_str().to_string(),
                name: clean_html_title(t.as_str()),
            });
        }
    }
    out
}

/// 在一组候选中挑评分最低者；全部匹配不上返回 None（调用方换下一种搜索方式）。
pub fn best_appid(term: &str, cands: &[SteamCandidate]) -> Option<String> {
    pick_best(term, cands.iter(), |c| c.name.as_str()).map(|c| c.appid.clone())
}

/// 商店页 HTML 里提取实际 header 图 URL（C# `TryFetchSteamCover` 2199，新游戏用 hash 路径）：
/// `https://…/store_item_assets/steam/apps/{appid}/[0-9a-f]+/header…{jpg|png|webp}`。
pub fn parse_store_item_assets(html: &str, appid: &str) -> Option<String> {
    let re = Regex::new(&format!(
        r#"https://[^"'\s]+/store_item_assets/steam/apps/{}/[0-9a-f]+/header[^"'\s]*?\.(?:jpg|png|webp)"#,
        regex::escape(appid)
    ))
    .ok()?;
    re.captures(html)
        .map(|c| c.get(0).unwrap().as_str().to_string())
}

/// appdetails（`?appids={id}&l=schinese`）响应里提取简体中文名（C# `SteamChineseName` 2236）：
/// 取第一个 `"name"` 字段 → JSON 反转义 → 形如 "Subnautica - 深海迷航" 时取含中文的后半段；
/// 最终结果不含 CJK 时返回 None（调用方放弃中文备用名）。
pub fn parse_appdetails_name(json: &str) -> Option<String> {
    let re = Regex::new(r#""name"\s*:\s*"((?:[^"\\]|\\.)*)""#).unwrap();
    let raw = re.captures(json)?.get(1)?.as_str();
    let mut name = unescape_json_string(raw);
    name = name.trim().to_string();
    if let Some(pos) = name.rfind(" - ") {
        let tail = &name[pos + 3..];
        if has_cjk(tail) {
            name = tail.to_string();
        }
    }
    if !has_cjk(&name) {
        return None;
    }
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn community_search_pick_exact() {
        let json = r#"[{"appid":"236850","name":"Hollow Knight"},{"appid":"1030300","name":"Hollow Knight: Silksong"}]"#;
        let cands = parse_community_search(json);
        assert_eq!(cands.len(), 2);
        assert_eq!(best_appid("Hollow Knight", &cands).as_deref(), Some("236850"));
        assert_eq!(best_appid("Silksong", &cands).as_deref(), Some("1030300"));
    }

    #[test]
    fn storesearch_name_before_id() {
        let json = r#"{"total":2,"items":[{"name":"Hollow Knight","id":236850},{"name":"Hollow Knight: Silksong","id":1030300}]}"#;
        let cands = parse_storesearch(json);
        assert_eq!(cands[0].name, "Hollow Knight");
        assert_eq!(cands[0].appid, "236850");
        assert_eq!(best_appid("Hollow Knight", &cands).as_deref(), Some("236850"));
    }

    #[test]
    fn store_html_only_results_region() {
        let html = r#"<div class="filter_notice">排除 <a href="https://store.steampowered.com/app/999999/Other/">Other</a></div>
        <div id="search_resultsRows">
          <a href="https://store.steampowered.com/app/236850/Hollow_Knight/">
            <span class="title">Hollow Knight</span></a>
        </div>"#;
        let cands = parse_store_html(html);
        assert_eq!(cands.len(), 1, "顶部的过滤提示区不应进入候选");
        assert_eq!(cands[0].appid, "236850");
        assert_eq!(best_appid("Hollow Knight", &cands).as_deref(), Some("236850"));
    }

    #[test]
    fn no_results_region_empty() {
        assert!(parse_store_html("<html>no rows here</html>").is_empty());
    }

    #[test]
    fn store_item_assets_hash_url() {
        let html = r#"<img src="https://cdn.akamai.steamstatic.com/store_item_assets/steam/apps/1234567/a1b2c3d4/header.jpg">other</img>"#;
        assert_eq!(
            parse_store_item_assets(html, "1234567").as_deref(),
            Some("https://cdn.akamai.steamstatic.com/store_item_assets/steam/apps/1234567/a1b2c3d4/header.jpg")
        );
        // 其它 appid 的图不匹配
        assert_eq!(parse_store_item_assets(html, "7654321"), None);
        assert_eq!(parse_store_item_assets("<html>nothing</html>", "1234567"), None);
    }

    #[test]
    fn appdetails_name_plain_cjk() {
        let json = r#"{"236850":{"success":true,"data":{"name":"空洞骑士","steam_appid":236850}}}"#;
        assert_eq!(parse_appdetails_name(json).as_deref(), Some("空洞骑士"));
    }

    #[test]
    fn appdetails_name_dash_tail() {
        let json = r#"{"name":"Subnautica - 深海迷航"}"#;
        assert_eq!(parse_appdetails_name(json).as_deref(), Some("深海迷航"));
    }

    #[test]
    fn appdetails_name_no_cjk_rejected() {
        let json = r#"{"name":"Hollow Knight"}"#;
        assert_eq!(parse_appdetails_name(json), None);
        // 尾部无中文时保留全名，但整体无 CJK → None
        let json2 = r#"{"name":"Game - Extra"}"#;
        assert_eq!(parse_appdetails_name(json2), None);
    }
}