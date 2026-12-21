//! Steam 封面获取管线（C# `TryFetchSteamCover` 2168 / `FetchCovers` 1977 /
//! `FetchMissingCovers` 1857 / `FetchMissingCoversQuiet` 921 / `LoadCoverIds` 1497 /
//! `SaveCoverId` 1518 / `ManualGames` 1539-1564 / `FileHashMd5` 1961）。
//! 纯解析在 tm-core（steam.rs），本模块只做 HTTP 编排与文件 IO。
//! 封面目录 = 修改器目录下 `_covers`（C# rootPath/_covers，`_` 开头不会被扫描器收进）。
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use md5::Digest as _;

use tm_core::naming::sanitize_file_name;
use tm_core::plugin_api::Fetcher;
use tm_core::steam::{
    best_appid, parse_appdetails_name, parse_community_search, parse_store_item_assets,
    parse_storesearch,
};

use crate::steam::store_search;
use crate::updates::percent_encode;

// ---------- 路径与登记表 ----------

/// C# `CoversDir` = rootPath/_covers（rootPath 即修改器目录）。
pub fn covers_dir(trainer_dir: &Path) -> PathBuf {
    trainer_dir.join("_covers")
}

/// C# `CoverFile` = _covers/SanitizeFileName(game).jpg。
pub fn cover_path(dir: &Path, game: &str) -> PathBuf {
    dir.join(format!("{}.jpg", sanitize_file_name(game)))
}

/// C# `CoverIdsFile`：_covers/CoverIds.txt（host 层持久化 appid 登记用）。
pub fn cover_ids_path(dir: &Path) -> PathBuf {
    dir.join("CoverIds.txt")
}

/// C# `ManualGamesFile`（_covers/ManualGames.txt）；v0.5.0 起手动获取封面登记用。
pub fn manual_games_path(dir: &Path) -> PathBuf {
    dir.join("ManualGames.txt")
}

/// C# `LoadCoverIds` 1497：`key=value` 行，取第一个 `=`，两侧 trim，同键先到先得。
pub fn load_cover_ids(path: &Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return map;
    };
    for line in text.lines() {
        if let Some(eq) = line.find('=') {
            if eq > 0 {
                let k = line[..eq].trim();
                let v = line[eq + 1..].trim();
                if !k.is_empty() && !v.is_empty() && !map.contains_key(k) {
                    map.insert(k.to_string(), v.to_string());
                }
            }
        }
    }
    map
}

/// C# `SaveCoverId` 1518：值未变则跳过；否则更新内存表并整体重写（按键排序）。
pub fn save_cover_id(map: &mut BTreeMap<String, String>, path: &Path, key: &str, appid: &str) {
    if map.get(key).map(|s| s.as_str()) == Some(appid) {
        return;
    }
    map.insert(key.to_string(), appid.to_string());
    let body = map
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\r\n");
    let _ = std::fs::write(path, format!("{body}\r\n"));
}

/// C# `LoadManualGames` 1542：每行一个游戏名，trim 后入集合。
pub fn load_manual_games(path: &Path) -> HashSet<String> {
    let mut set = HashSet::new();
    if let Ok(text) = std::fs::read_to_string(path) {
        for line in text.lines() {
            let t = line.trim();
            if !t.is_empty() {
                set.insert(t.to_string());
            }
        }
    }
    set
}

/// C# `SaveManualGame` 1558：不存在才追加一行。
/// （手工封面登记的写入口，设置页 4d 接 UI 时用；先保留避免丢逻辑。）
#[allow(dead_code)]
pub fn save_manual_game(path: &Path, game: &str) {
    let t = game.trim();
    if t.is_empty() {
        return;
    }
    if load_manual_games(path).contains(t) {
        return;
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{t}");
    }
}

/// C# `FileHashMd5` 1961：小写 hex；读失败返回 None。
pub fn md5_of_file(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let mut hasher = md5::Md5::new();
    hasher.update(&bytes);
    let digest = hasher.finalize();
    Some(digest.iter().map(|b| format!("{b:02x}")).collect())
}

// ---------- 网络抓取 ----------

/// C# `HttpGetBytesOrNone` 2224：<=500 字节视为无效（多为 404 占位页）。
fn get_bytes_or_none(fetcher: &dyn Fetcher, url: &str) -> Option<Vec<u8>> {
    let b = fetcher.get_bytes(url).ok()?;
    if b.len() > 500 {
        Some(b)
    } else {
        None
    }
}

/// 三段式 appid 搜索（C# 2185-2189）：社区 SearchApps → 商店 storesearch JSON → 商店搜索页。
/// `ids` 非空且 search 与 game 相同（忽略大小写）时先查封面登记表（C# 步骤 0，免搜索防限流）。
pub fn resolve_appid(
    fetcher: &dyn Fetcher,
    ids: Option<&BTreeMap<String, String>>,
    game: &str,
    search: &str,
) -> Option<String> {
    if let (Some(ids), true) = (ids, search.eq_ignore_ascii_case(game)) {
        if let Some(id) = ids.get(sanitize_file_name(game).as_str()) {
            return Some(id.clone());
        }
    }
    // 1) 社区接口（英文效果好，中文常返回空）
    let url = format!(
        "https://steamcommunity.com/actions/SearchApps/{}",
        percent_encode(search)
    );
    if let Ok(json) = fetcher.get_text(&url) {
        if let Some(id) = best_appid(search, &parse_community_search(&json)) {
            return Some(id);
        }
    }
    // 2) 商店搜索 JSON 接口（比搜索页稳定）
    let url = format!(
        "https://store.steampowered.com/api/storesearch/?term={}&l=schinese&cc=US",
        percent_encode(search)
    );
    if let Ok(json) = fetcher.get_text(&url) {
        if let Some(id) = best_appid(search, &parse_storesearch(&json)) {
            return Some(id);
        }
    }
    // 3) 商店搜索结果页（支持中文关键词）
    store_search(fetcher, search)
}

/// C# `SteamChineseName` 2236：appdetails（schinese）取官方中文名；无中文返回 None。
pub fn steam_chinese_name(fetcher: &dyn Fetcher, appid: &str) -> Option<String> {
    let url = format!(
        "https://store.steampowered.com/api/appdetails?appids={appid}&l=schinese"
    );
    let json = fetcher.get_text(&url).ok()?;
    parse_appdetails_name(&json)
}

/// 单游戏封面抓取结果。
#[derive(Debug, Clone)]
pub struct CoverOutcome {
    /// 命中的 Steam appid（调试/诊断用，主流程不读）。
    #[allow(dead_code)]
    pub appid: String,
    /// Steam 官方中文名（无中文名 / 抓取失败为 None）；调用方决定是否写 GameNames。
    pub cn: Option<String>,
}

/// C# `TryFetchSteamCover` 2168 全管线：
/// 0) 登记表命中（仅 search==game）→ 1-3) 三段式搜索 →
/// 4) header.jpg → 5) 商店页 store_item_assets → 6) library_hero；
/// 成功后写封面文件并登记 appid（内存表 + 文件）。
pub fn try_fetch_steam_cover(
    fetcher: &dyn Fetcher,
    dir: &Path,
    game: &str,
    search: &str,
    ids: &mut BTreeMap<String, String>,
) -> Option<CoverOutcome> {
    let appid = resolve_appid(fetcher, Some(ids), game, search)?;
    // 4) 常规 header 图（460x215）
    let mut img = get_bytes_or_none(
        fetcher,
        &format!("https://cdn.steamstatic.com/steam/apps/{appid}/header.jpg"),
    );
    // 5) 备选：商店页 HTML 提取实际 header 图 URL（新游戏用 hash 路径）
    if img.is_none() {
        let url = format!("https://store.steampowered.com/app/{appid}/?l=schinese");
        if let Ok(html) = fetcher.get_text(&url) {
            if let Some(img_url) = parse_store_item_assets(&html, &appid) {
                img = get_bytes_or_none(fetcher, &img_url);
            }
        }
    }
    // 6) 再备选：library_hero 大图
    if img.is_none() {
        img = get_bytes_or_none(
            fetcher,
            &format!("https://cdn.steamstatic.com/steam/apps/{appid}/library_hero.jpg"),
        );
    }
    let img = img?;
    let _ = std::fs::create_dir_all(dir);
    std::fs::write(cover_path(dir, game), img).ok()?;
    save_cover_id(ids, &cover_ids_path(dir), &sanitize_file_name(game), &appid);
    let cn = steam_chinese_name(fetcher, &appid);
    Some(CoverOutcome {
        appid,
        cn: cn.filter(|c| c != game),
    })
}

/// C# `FetchCovers` 1977：批量抓取（force 先删旧封面），英文名失败换中文名再搜。
/// `games` 为 (游戏名, 中文名) 列表；progress 回调 (已完成数, 游戏名, 成功数)。
/// 返回 (done, ok, 抓到的中文名对)——中文名对由调用方持久化（C# 在管线内 SaveGameName）。
pub fn fetch_covers(
    fetcher: &dyn Fetcher,
    dir: &Path,
    games: &[(String, Option<String>)],
    force: bool,
    mut ids: BTreeMap<String, String>,
    progress: &dyn Fn(usize, &str, usize),
) -> (usize, usize, Vec<(String, String)>) {
    if std::fs::create_dir_all(dir).is_err() {
        return (0, 0, Vec::new());
    }
    let mut done = 0usize;
    let mut ok = 0usize;
    let mut names = Vec::new();
    for (g, cn) in games {
        if force {
            let p = cover_path(dir, g);
            if p.exists() {
                let _ = std::fs::remove_file(&p);
            }
        }
        let mut got = try_fetch_steam_cover(fetcher, dir, g, g, &mut ids);
        if got.is_none() {
            // 英文名搜不到时用中文名再搜（C# 2006）
            if let Some(cn) = cn.as_deref().filter(|c| !c.is_empty() && *c != g.as_str()) {
                got = try_fetch_steam_cover(fetcher, dir, g, cn, &mut ids);
            }
        }
        if let Some(outcome) = got {
            ok += 1;
            if let Some(cn) = outcome.cn {
                names.push((g.clone(), cn));
            }
        }
        done += 1;
        progress(done, g, ok);
    }
    (done, ok, names)
}

/// 缺失封面的完整规划结果（C# `FetchMissingCovers` 1857 的去重 + 手工更新部分）。
#[derive(Debug, Default)]
pub struct MissingPlan {
    /// 缺封面的游戏（去重后）
    pub missing: Vec<String>,
    /// 需要静默更新的手工获取游戏（已有封面 + 已登记 appid）
    pub manual_update: Vec<String>,
    /// 合并后的抓取清单 = missing + manual_update（C# 1940）
    pub todo: Vec<String>,
    /// 是否检测到"多游戏共用同一张封面"并已删除
    pub has_dups: bool,
}

/// C# `FetchMissingCovers` 1857 的计划部分：
/// - 收集缺封面游戏（调用方负责先过滤 `(未整理)` 与 installedOnly）；
/// - MD5 相同的封面分组：登记表里 appid 全同 → 同一游戏不同版本，保留；
///   否则删除全部并把这些游戏加回重抓（1869-1913）；
/// - ManualGames.txt 里已有封面且登记了 appid 的游戏 → 静默更新（1919-1939）。
/// 删除重复封面是本函数的副作用（与 C# 一致，发生在确认框之前）。
pub fn plan_missing(games: &[String], dir: &Path) -> MissingPlan {
    let mut plan = MissingPlan::default();
    // 缺封面收集（去重）
    let mut seen = HashSet::new();
    for g in games {
        if seen.insert(g.clone()) && !cover_path(dir, g).exists() {
            plan.missing.push(g.clone());
        }
    }
    // stem → 游戏名（首个优先，C# 1874-1880）
    let mut stem_to_game: BTreeMap<String, String> = BTreeMap::new();
    for g in games {
        let st = sanitize_file_name(g);
        stem_to_game.entry(st).or_insert_with(|| g.clone());
    }
    // MD5 重复分组
    let ids = load_cover_ids(&cover_ids_path(dir));
    if dir.is_dir() {
        if let Ok(rd) = std::fs::read_dir(dir) {
            let mut by_hash: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
            let mut files: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .map(|x| x.eq_ignore_ascii_case("jpg"))
                        .unwrap_or(false)
                })
                .collect();
            files.sort();
            for f in &files {
                if let Some(h) = md5_of_file(f) {
                    by_hash.entry(h).or_default().push(f.clone());
                }
            }
            for group in by_hash.values() {
                if group.len() < 2 {
                    continue;
                }
                // 全部 stem 都在登记表且 appid 相同 → 正常共用，跳过
                let mut same_app = true;
                let mut known: Option<&String> = None;
                for f in group {
                    let st = f
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    match ids.get(&st) {
                        None => {
                            same_app = false;
                            break;
                        }
                        Some(id) => {
                            if let Some(k) = known {
                                if k != id {
                                    same_app = false;
                                    break;
                                }
                            } else {
                                known = Some(id);
                            }
                        }
                    }
                }
                if same_app {
                    continue;
                }
                plan.has_dups = true;
                for f in group {
                    let st = f
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    if let Some(g) = stem_to_game.get(&st) {
                        if !plan.missing.contains(g) {
                            plan.missing.push(g.clone());
                        }
                    }
                    let _ = std::fs::remove_file(f);
                }
            }
        }
    }
    // 手工获取游戏的静默更新（1919-1939）
    let manual = load_manual_games(&manual_games_path(dir));
    if !manual.is_empty() {
        for g in games {
            if !manual.contains(g) {
                continue;
            }
            if !cover_path(dir, g).exists() {
                continue; // 缺封面的已在 missing 里
            }
            if plan.missing.contains(g) {
                continue;
            }
            let st = sanitize_file_name(g);
            if !ids.contains_key(&st) {
                continue; // 没有 appid 登记则保持原样
            }
            if !plan.manual_update.contains(g) {
                plan.manual_update.push(g.clone());
            }
        }
    }
    plan.todo = plan.missing.clone();
    for g in &plan.manual_update {
        if !plan.todo.contains(g) {
            plan.todo.push(g.clone());
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_core::plugin_api::FetchError;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "tm_covers_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// 万能假图：必须 >500 字节（C# HttpGetBytesOrNone 的有效性门槛）。
    fn fake_img() -> Vec<u8> {
        let mut v = vec![0xff, 0xd8, 0xff, 0xe0];
        v.extend(std::iter::repeat(b'C').take(600));
        v
    }

    struct Mock {
        /// 社区搜索命中词（明文游戏名；按 percent_encode 匹配 URL）
        community_hit: &'static str,
        /// storesearch 命中词
        storesearch_hit: &'static str,
        /// 商店 HTML 搜索页命中词
        store_hit: &'static str,
        /// header.jpg 直接可用的 appid
        header_ok: &'static str,
        /// 商店页含 store_item_assets 图的 appid
        assets_appid: &'static str,
        /// library_hero 可用的 appid
        hero_ok: &'static str,
        /// appdetails 返回的中文名 JSON
        cn_json: Option<String>,
        /// 搜索命中时返回的 appid
        appid: &'static str,
    }

    impl Default for Mock {
        fn default() -> Self {
            Mock {
                community_hit: "",
                storesearch_hit: "",
                store_hit: "",
                header_ok: "",
                assets_appid: "",
                hero_ok: "",
                cn_json: None,
                appid: "236850",
            }
        }
    }

    impl Fetcher for Mock {
        fn get_text(&self, url: &str) -> Result<String, FetchError> {
            if url.contains("steamcommunity.com/actions/SearchApps/") {
                if !self.community_hit.is_empty()
                    && url.contains(&percent_encode(self.community_hit))
                {
                    return Ok(format!(
                        r#"[{{"appid":"{}","name":"{}"}}]"#,
                        self.appid, self.community_hit
                    ));
                }
                return Ok("[]".to_string());
            }
            if url.contains("/api/storesearch/") {
                if !self.storesearch_hit.is_empty()
                    && url.contains(&percent_encode(self.storesearch_hit))
                {
                    return Ok(format!(
                        r#"{{"items":[{{"name":"{}","id":{}}}]}}"#,
                        self.storesearch_hit, self.appid
                    ));
                }
                return Ok(r#"{"items":[]}"#.to_string());
            }
            if url.contains("store.steampowered.com/search/") {
                if !self.store_hit.is_empty() && url.contains(&percent_encode(self.store_hit)) {
                    return Ok(format!(
                        r#"<div id="search_resultsRows"><a href="https://store.steampowered.com/app/{a}/x/"><span class="title">{t}</span></a></div>"#,
                        a = self.appid, t = self.store_hit
                    ));
                }
                return Ok("<html>none</html>".to_string());
            }
            if url.contains("/api/appdetails") {
                return match &self.cn_json {
                    Some(s) => Ok(s.clone()),
                    None => Err(FetchError::Network("offline".into())),
                };
            }
            if !self.assets_appid.is_empty()
                && url.contains(&format!("/app/{}/", self.assets_appid))
            {
                return Ok(format!(
                    r#"<img src="https://cdn.akamai.steamstatic.com/store_item_assets/steam/apps/{}/aabbccdd/header.jpg">"#,
                    self.assets_appid
                ));
            }
            Err(FetchError::Network("unexpected url".into()))
        }
        fn get_bytes(&self, url: &str) -> Result<Vec<u8>, FetchError> {
            if !self.header_ok.is_empty()
                && url.contains(&format!("/apps/{}/header.jpg", self.header_ok))
            {
                return Ok(fake_img());
            }
            if !self.hero_ok.is_empty()
                && url.contains(&format!("/apps/{}/library_hero.jpg", self.hero_ok))
            {
                return Ok(fake_img());
            }
            if url.contains("store_item_assets") {
                return Ok(fake_img());
            }
            Err(FetchError::Network("no".into()))
        }
    }

    #[test]
    fn cover_ids_roundtrip_and_first_wins() {
        let d = temp_dir("ids");
        let p = d.join("CoverIds.txt");
        std::fs::write(
            &p,
            "Alpha=111\nAlpha=999\nbadline\n Beta = 222 \nGamma=333\n",
        )
        .unwrap();
        let ids = load_cover_ids(&p);
        assert_eq!(ids.get("Alpha").map(|s| s.as_str()), Some("111"));
        assert_eq!(ids.get("Beta").map(|s| s.as_str()), Some("222"));
        assert_eq!(ids.get("Gamma").map(|s| s.as_str()), Some("333"));
        assert_eq!(ids.len(), 3);
        // 保存：排序 + 未变跳过
        let mut m = ids;
        save_cover_id(&mut m, &p, "Alpha", "111"); // 未变 → 不写
        save_cover_id(&mut m, &p, "Zed", "444");
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("Alpha=111"));
        assert!(text.contains("Zed=444"));
        assert!(text.find("Alpha=111") < text.find("Zed=444"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn manual_games_append_once() {
        let d = temp_dir("manual");
        let p = d.join("ManualGames.txt");
        save_manual_game(&p, "Some Game");
        save_manual_game(&p, "Some Game");
        save_manual_game(&p, " Other ");
        let set = load_manual_games(&p);
        assert_eq!(set.len(), 2);
        assert!(set.contains("Some Game"));
        assert!(set.contains("Other"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn resolve_registry_shortcut_and_fallbacks() {
        let d = temp_dir("resolve");
        let dir = covers_dir(&d);
        std::fs::create_dir_all(&dir).unwrap();
        let p = cover_ids_path(&dir);
        // sanitize_file_name 保留空格（C# SanitizeFileName 同理），键就是原名
        std::fs::write(&p, "Hollow Knight=236850\n").unwrap();
        let ids = load_cover_ids(&p);
        let m = Mock::default();
        // search==game → 登记表命中，零网络请求
        assert_eq!(
            resolve_appid(&m, Some(&ids), "Hollow Knight", "Hollow Knight").as_deref(),
            Some("236850")
        );
        // 手动关键词（search!=game）→ 不走登记表，走三段式（全空 mock → None）
        assert_eq!(resolve_appid(&m, Some(&ids), "Hollow Knight", "空洞骑士"), None);
        // 社区接口命中（mock 内部按 percent_encode 匹配 URL）
        let m2 = Mock { community_hit: "Hollow Knight", ..Default::default() };
        assert_eq!(
            resolve_appid(&m2, None, "Hollow Knight", "Hollow Knight").as_deref(),
            Some("236850")
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn fetch_pipeline_header_then_assets_then_hero() {
        let d = temp_dir("pipeline");
        let dir = covers_dir(&d);
        let mut ids = BTreeMap::new();
        // header 直接可用（社区接口先命中 appid=111）
        let m = Mock {
            community_hit: "Game A",
            appid: "111",
            header_ok: "111",
            ..Default::default()
        };
        let out = try_fetch_steam_cover(&m, &dir, "Game A", "Game A", &mut ids);
        assert_eq!(out.unwrap().appid, "111");
        assert!(cover_path(&dir, "Game A").exists());
        assert_eq!(ids.get("Game A").map(|s| s.as_str()), Some("111"));
        // header 404 → 商店页 store_item_assets
        let m2 = Mock {
            community_hit: "Game B",
            appid: "222",
            assets_appid: "222",
            ..Default::default()
        };
        let out2 = try_fetch_steam_cover(&m2, &dir, "Game B", "Game B", &mut ids);
        assert_eq!(out2.unwrap().appid, "222");
        assert!(cover_path(&dir, "Game B").exists());
        // 搜索命中但所有图源都失败 → None
        let m3 = Mock {
            community_hit: "Game D",
            appid: "444",
            ..Default::default()
        };
        assert!(try_fetch_steam_cover(&m3, &dir, "Game D", "Game D", &mut ids).is_none());
        // header/library_hero 全失败 → hero 兜底命中
        let m4 = Mock {
            community_hit: "Game E",
            appid: "555",
            hero_ok: "555",
            ..Default::default()
        };
        let out4 = try_fetch_steam_cover(&m4, &dir, "Game E", "Game E", &mut ids);
        assert_eq!(out4.unwrap().appid, "555");
        assert!(cover_path(&dir, "Game E").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn fetch_covers_cn_fallback_and_report() {
        let d = temp_dir("batch");
        let dir = covers_dir(&d);
        // "Test Game" 用英文搜不到，只有中文名 "空洞骑士" 能命中商店搜索页 → 验证回退
        let m = Mock {
            store_hit: "空洞骑士",
            header_ok: "236850",
            ..Default::default()
        };
        let games = vec![("Test Game".to_string(), Some("空洞骑士".to_string()))];
        let (done, ok, names) = fetch_covers(&m, &dir, &games, false, BTreeMap::new(), &|_, _, _| {});
        assert_eq!((done, ok), (1, 1));
        assert!(cover_path(&dir, "Test Game").exists());
        assert!(names.is_empty()); // mock 无 appdetails → 无中文名
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn plan_missing_dedup_and_manual_update() {
        let d = temp_dir("plan");
        let dir = covers_dir(&d);
        std::fs::create_dir_all(&dir).unwrap();
        // 两张内容相同的封面：Game A / Game B
        let img = fake_img();
        std::fs::write(cover_path(&dir, "Game A"), &img).unwrap();
        std::fs::write(cover_path(&dir, "Game B"), &img).unwrap();
        // Game C 已有封面且登记 appid + ManualGames → 静默更新
        std::fs::write(cover_path(&dir, "Game C"), b"different content 1234567890abcdef").unwrap();
        std::fs::write(
            cover_ids_path(&dir),
            "Game C=333\n", // 注意：A/B 未登记 → 判定为错误共用
        )
        .unwrap();
        std::fs::write(manual_games_path(&dir), "Game C\n").unwrap();

        let games = vec![
            "Game A".to_string(),
            "Game B".to_string(),
            "Game C".to_string(),
            "Game D".to_string(), // 缺封面
        ];
        let plan = plan_missing(&games, &dir);
        assert!(plan.has_dups);
        assert!(plan.missing.contains(&"Game A".to_string()));
        assert!(plan.missing.contains(&"Game B".to_string()));
        assert!(plan.missing.contains(&"Game D".to_string()));
        assert!(!cover_path(&dir, "Game A").exists());
        assert!(!cover_path(&dir, "Game B").exists());
        assert_eq!(plan.manual_update, vec!["Game C".to_string()]);
        assert_eq!(plan.todo.len(), 4);
        // 同 appid 的一组不删
        std::fs::write(cover_path(&dir, "Game E"), &img).unwrap();
        std::fs::write(cover_path(&dir, "Game F"), &img).unwrap();
        let p = cover_ids_path(&dir);
        let text = std::fs::read_to_string(&p).unwrap();
        std::fs::write(&p, format!("{text}Game E=555\nGame F=555\n")).unwrap();
        let plan2 = plan_missing(&["Game E".to_string(), "Game F".to_string()], &dir);
        assert!(!plan2.has_dups);
        assert!(cover_path(&dir, "Game E").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn md5_of_file_stable() {
        let d = temp_dir("md5");
        let p = d.join("x.bin");
        std::fs::write(&p, b"abc").unwrap();
        // "abc" 的 MD5
        assert_eq!(
            md5_of_file(&p).as_deref(),
            Some("900150983cd24fb0d6963f7d28e17f72")
        );
        assert_eq!(md5_of_file(&d.join("nope")), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}