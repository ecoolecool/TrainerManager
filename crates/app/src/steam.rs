//! Steam appid 在线搜索（C# `DetectPlatforms` 2651 / `SteamSearchAppIdStore` 2394）。
//! 流程与 C# 一致：商店 HTML 搜索页优先；查不到等 2.5s 重试一次；
//! 再试中文名（同样一次重试）；仍无则写负缓存 "-"。游戏间睡 300ms 防限流。
use std::collections::BTreeMap;
use std::time::Duration;

use tm_core::plugin_api::Fetcher;
use tm_core::steam::{best_appid, parse_store_html};

use crate::updates::percent_encode;

pub(crate) fn store_search(fetcher: &dyn Fetcher, term: &str) -> Option<String> {
    let url = format!(
        "https://store.steampowered.com/search/?l=schinese&term={}",
        percent_encode(term)
    );
    let html = fetcher.get_text(&url).ok()?;
    let cands = parse_store_html(&html);
    best_appid(term, &cands)
}

/// 单游戏搜索：英文名 →（2.5s 重试）→ 中文名 →（2.5s 重试）。
pub fn search_appid(fetcher: &dyn Fetcher, game: &str, cn: Option<&str>) -> Option<String> {
    let mut id = store_search(fetcher, game);
    if id.is_none() {
        std::thread::sleep(Duration::from_millis(2500));
        id = store_search(fetcher, game);
    }
    if id.is_none() {
        // C# 2676：cn != null && cn != g 才试中文名
        if let Some(cn) = cn.filter(|c| *c != game && !c.trim().is_empty()) {
            id = store_search(fetcher, cn);
            if id.is_none() {
                std::thread::sleep(Duration::from_millis(2500));
                id = store_search(fetcher, cn);
            }
        }
    }
    id
}

/// 批量刷新缓存：只查缓存里没有的游戏（当天负缓存 "-" 算已有）。
/// 返回 (新缓存, 是否有新增)。工作线程调用，内含限流 sleep。
pub fn refresh_cache(
    fetcher: &dyn Fetcher,
    games: &[(String, Option<String>)],
    cache: &BTreeMap<String, String>,
    _today: &str,
) -> (BTreeMap<String, String>, bool) {
    let mut out = cache.clone();
    let mut dirty = false;
    for (game, cn) in games {
        if out.contains_key(game) {
            continue;
        }
        let id = search_appid(fetcher, game, cn.as_deref()).unwrap_or_else(|| "-".to_string());
        out.insert(game.clone(), id);
        dirty = true;
        std::thread::sleep(Duration::from_millis(300)); // 避免商店接口限流（C# 2690）
    }
    (out, dirty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_core::plugin_api::FetchError;

    struct Mock;
    impl Fetcher for Mock {
        fn get_text(&self, url: &str) -> Result<String, FetchError> {
            if url.contains("Hollow%20Knight") || url.contains("Hollow+Knight") {
                Ok(
                    r#"<div id="search_resultsRows"><a href="https://store.steampowered.com/app/236850/Hollow_Knight/"><span class="title">Hollow Knight</span></a></div>"#
                        .to_string(),
                )
            } else {
                Ok("<html>no results</html>".to_string())
            }
        }
        fn get_bytes(&self, _url: &str) -> Result<Vec<u8>, FetchError> {
            Err(FetchError::Network("no".into()))
        }
    }

    #[test]
    fn refresh_cache_finds_and_skips_existing() {
        let mut cache = BTreeMap::new();
        cache.insert("Elden Ring".to_string(), "-".to_string()); // 已有（当天负缓存）→ 跳过
        let games = vec![
            ("Hollow Knight".to_string(), None),
            ("Elden Ring".to_string(), None),
        ];
        let (out, dirty) = refresh_cache(&Mock, &games, &cache, "2026-12-21");
        assert!(dirty);
        assert_eq!(out.get("Hollow Knight").map(|s| s.as_str()), Some("236850"));
        assert_eq!(out.get("Elden Ring").map(|s| s.as_str()), Some("-"));
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn search_appid_exact_match_wins() {
        let id = search_appid(&Mock, "Hollow Knight", None);
        assert_eq!(id.as_deref(), Some("236850"));
    }
}