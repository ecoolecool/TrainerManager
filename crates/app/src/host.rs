//! `pf.*` 宿主分发层（契约 §6）：设置页与 QuickJS 插件共用同一分发器。
//! 权限分级在分发入口检查（`tm_core::plugin_api::allowed`，默认拒绝）。
//! 网络/文件操作可能阻塞，调用方必须不在 UI 线程（设置页经 WebView2 消息泵
//! 异步派发，插件在宿主线程）。
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Local;
use serde_json::{json, Value};

use tm_core::config::{Store, Theme};
use tm_core::marks::{parse_marks, render_marks};
use tm_core::model::{BadgeKind, UNSORTED};
use tm_core::plugin_api::{is_whitelisted_url, PfApi, PfError, Tier};

/// 插件/设置页可见的游戏行快照（不带封面像素）。
#[derive(Clone, Debug)]
pub struct RowView {
    pub game: String,
    pub cn: Option<String>,
    pub platform: Option<String>,
    pub size: u64,
    pub local_max: chrono::NaiveDateTime,
    pub files: Vec<(String, u64)>, // (文件名, 大小)
    /// 修改器文件所在目录（C# `Path.GetDirectoryName(en.Path)`；下载落盘用）。
    pub folder: PathBuf,
}

/// 分发器上下文：启动时快照 + 可写探测；变更类方法自行读写 data/。
pub struct HostCtx {
    pub root: PathBuf,
    pub data_dir: PathBuf,
    pub plugins_dir: PathBuf,
    pub writable: bool,
    pub theme: Theme,
    pub trainer_dir: Option<PathBuf>,
    pub install_dirs: Vec<PathBuf>,
    pub rows: Vec<RowView>,
    pub steam_installed_count: usize,
    pub epic_names: Vec<String>,
    pub custom_dirs: Vec<PathBuf>,
    pub plugins: Vec<(String, PathBuf)>,
    pub fetcher: Arc<dyn tm_core::plugin_api::Fetcher + Send + Sync>,
}

fn err(code: &str, msg: impl Into<String>) -> Result<Value, PfError> {
    Err(PfError { code: code.into(), message: msg.into() })
}

/// 分发入口。`tier` 决定权限；未知/越权/不支持都转成 `PfResponse.error`。
pub fn dispatch(ctx: &HostCtx, api: PfApi, tier: Tier, payload: &Value) -> Result<Value, PfError> {
    if !tm_core::plugin_api::allowed(api, tier) {
        return Err(PfError::denied(api));
    }
    match api {
        PfApi::HostInfo => Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "root": ctx.root.to_string_lossy(),
            "plugins_dir": ctx.plugins_dir.to_string_lossy(),
            "writable": ctx.writable,
            "theme": format!("{:?}", ctx.theme),
            "trainer_dir": ctx.trainer_dir.as_ref().map(|p| p.to_string_lossy().to_string()),
        })),
        PfApi::ConfigGet => {
            let store = Store::new(&ctx.data_dir);
            let (cfg, source) = store.load();
            Ok(json!({
                "source": format!("{:?}", source),
                "trainer_dir": cfg.trainer_dir.as_ref().map(|r| r.absolute.clone()),
                "install_dirs": cfg.install_dirs.iter().map(|r| r.absolute.as_str()).collect::<Vec<_>>(),
                "theme": format!("{:?}", cfg.theme),
                "game_names": cfg.game_names,
            }))
        }
        PfApi::ConfigSet => {
            if !ctx.writable {
                return err("readonly", "data/ 不可写（只读便携目录）");
            }
            let store = Store::new(&ctx.data_dir);
            let (mut cfg, _) = store.load();
            if let Some(t) = payload.get("theme").and_then(|v| v.as_str()) {
                cfg.theme = match t {
                    "dark" => Theme::Dark,
                    "light" => Theme::Light,
                    _ => Theme::System,
                };
            }
            if let Some(names) = payload.get("game_names").and_then(|v| v.as_object()) {
                for (k, v) in names {
                    if let Some(v) = v.as_str() {
                        cfg.game_names.insert(k.clone(), v.to_string());
                    }
                }
            }
            store.save(&cfg).map_err(|e| PfError { code: "io".into(), message: e.to_string() })?;
            Ok(json!({ "saved": true }))
        }
        PfApi::GamesList => Ok(json!({
            "rows": ctx.rows.iter().map(|r| json!({
                "game": r.game,
                "cn": r.cn,
                "platform": r.platform,
                "size": r.size,
                "files": r.files.len(),
            })).collect::<Vec<_>>(),
        })),
        PfApi::GameGet => {
            let game = payload.get("game").and_then(|v| v.as_str()).unwrap_or("");
            let Some(row) = ctx.rows.iter().find(|r| r.game == game) else {
                return err("not_found", format!("游戏不存在: {game}"));
            };
            Ok(json!({
                "game": row.game,
                "cn": row.cn,
                "platform": row.platform,
                "files": row.files.iter().map(|(n, s)| json!({ "name": n, "size": s })).collect::<Vec<_>>(),
            }))
        }
        PfApi::CoversSearch => {
            // 按游戏名（或手动关键词）搜 Steam appid + 官方中文名（不写盘）。
            let game = payload.get("game").and_then(|v| v.as_str()).unwrap_or("");
            if game.is_empty() {
                return err("bad_payload", "缺少 game 参数");
            }
            let search = payload.get("search").and_then(|v| v.as_str()).unwrap_or(game);
            let appid = crate::covers::resolve_appid(&*ctx.fetcher, None, game, search);
            let cn = appid
                .as_deref()
                .and_then(|a| crate::covers::steam_chinese_name(&*ctx.fetcher, a));
            Ok(json!({ "game": game, "appid": appid, "cn": cn }))
        }
        PfApi::CoversFetch => {
            // 批量抓封面到 <修改器目录>/_covers（C# `FetchCovers`）。
            // 阻塞网络操作：调用方保证不在 UI 线程（设置页消息泵 / 插件宿主线程）。
            let Some(trainer_dir) = ctx.trainer_dir.as_ref() else {
                return err("not_found", "未找到修改器目录");
            };
            let dir = crate::covers::covers_dir(trainer_dir);
            let force = payload.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
            let games: Vec<String> = match payload.get("games").and_then(|v| v.as_array()) {
                Some(a) => a.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
                None => ctx
                    .rows
                    .iter()
                    .filter(|r| r.game != UNSORTED)
                    .map(|r| r.game.clone())
                    .collect(),
            };
            if games.is_empty() {
                return Ok(json!({ "done": 0, "ok": 0, "names": [] }));
            }
            let pairs: Vec<(String, Option<String>)> = games
                .iter()
                .map(|g| {
                    let cn = ctx.rows.iter().find(|r| &r.game == g).and_then(|r| r.cn.clone());
                    (g.clone(), cn)
                })
                .collect();
            let ids = crate::covers::load_cover_ids(&crate::covers::cover_ids_path(&dir));
            let (done, ok, names) =
                crate::covers::fetch_covers(&*ctx.fetcher, &dir, &pairs, force, ids, &|_, _, _| {});
            // 中文名单独持久化（C# 管线内 SaveGameName → 这里写 data/ 配置）
            if !names.is_empty() && ctx.writable {
                let store = Store::new(&ctx.data_dir);
                let (mut cfg, _) = store.load();
                for (en, cn) in &names {
                    cfg.game_names.insert(en.clone(), cn.clone());
                }
                store.save(&cfg).map_err(|e| PfError { code: "io".into(), message: e.to_string() })?;
            }
            Ok(json!({
                "done": done, "ok": ok,
                "names": names.iter().map(|(g, c)| json!({ "game": g, "cn": c })).collect::<Vec<_>>(),
            }))
        }
        PfApi::PlatformsScan => {
            let installed: Vec<&str> = ctx
                .rows
                .iter()
                .filter_map(|r| r.platform.as_deref())
                .collect();
            Ok(json!({
                "steam_installed_count": ctx.steam_installed_count,
                "epic_names": ctx.epic_names,
                "custom_dirs": ctx.custom_dirs.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>(),
                "detected": installed,
            }))
        }
        PfApi::UpdatesCheck => {
            let games: Vec<String> = payload
                .get("games")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                .unwrap_or_else(|| {
                    ctx.rows
                        .iter()
                        .filter(|r| r.game != UNSORTED)
                        .map(|r| r.game.clone())
                        .collect()
                });
            let items: Vec<crate::updates::CheckItem> = games
                .iter()
                .filter_map(|g| {
                    ctx.rows
                        .iter()
                        .find(|r| &r.game == g)
                        .map(|r| crate::updates::CheckItem { game: r.game.clone(), local_max: r.local_max })
                })
                .collect();
            let map = crate::updates::check_updates(&*ctx.fetcher, &items);
            Ok(json!({
                "updates": map.iter().map(|(g, i)| (g.clone(), json!({
                    "has_update": i.has_update,
                    "link": i.link,
                    "modified": i.modified.map(|m| m.format("%Y-%m-%d").to_string()),
                }))).collect::<BTreeMap<_, _>>(),
            }))
        }
        PfApi::UpdatesDownload => {
            // 下载最新 FLiNG 修改器到游戏文件夹（C# `DownloadLatest` 3264）。
            // 权限白名单只放行 Settings（tier 检查在入口）。
            let game = payload.get("game").and_then(|v| v.as_str()).unwrap_or("");
            let Some(row) = ctx.rows.iter().find(|r| r.game == game) else {
                return err("not_found", format!("游戏不存在: {game}"));
            };
            let folder = row.folder.clone();
            if !folder.is_dir() {
                return err("not_found", "找不到游戏文件夹。");
            }
            let Some(trainer_dir) = ctx.trainer_dir.as_ref() else {
                return err("not_found", "未找到修改器目录");
            };
            // FLiNG 缓存（C# `GetFlingInfo`：没查过更新就不给下）
            let cache_path = trainer_dir.join("_fling_updates.txt");
            let mut fling: BTreeMap<String, tm_core::model::FlingInfo> =
                std::fs::read_to_string(&cache_path)
                    .ok()
                    .map(|t| crate::updates::load_fling_cache_from_text(&t))
                    .unwrap_or_default();
            let link = fling.get(game).map(|i| i.link.clone()).unwrap_or_default();
            if link.is_empty() {
                return err("no_update", "该游戏还没有检查过更新，请先点击“游戏修改器更新”。");
            }
            let out = crate::updates::download_latest(&*ctx.fetcher, &link, &folder)
                .map_err(|e| PfError { code: "download".into(), message: e })?;
            // C# 3344-3346：has_update=false + SaveFlingCache + MarkRecent("upd")
            if let Some(fi) = fling.get_mut(game) {
                fi.has_update = false;
            }
            if ctx.writable {
                let _ = std::fs::write(&cache_path, crate::updates::render_fling_cache(&fling));
                let marks_path = trainer_dir.join("_recent_marks.txt");
                let mut marks: BTreeMap<String, (BadgeKind, chrono::NaiveDate)> =
                    std::fs::read_to_string(&marks_path)
                        .ok()
                        .map(|t| parse_marks(&t))
                        .unwrap_or_default();
                marks.insert(game.to_string(), (BadgeKind::Upd, Local::now().date_naive()));
                let _ = std::fs::write(&marks_path, render_marks(&marks));
            }
            Ok(json!({
                "file": out.file_name,
                "folder": out.folder.to_string_lossy(),
                "path": out.out_path.to_string_lossy(),
            }))
        }
        PfApi::DirsGet => Ok(json!({
            "trainer_dir": ctx.trainer_dir.as_ref().map(|p| p.to_string_lossy().to_string()),
            "install_dirs": ctx.install_dirs.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>(),
        })),
        PfApi::DirsSet => {
            if !ctx.writable {
                return err("readonly", "data/ 不可写（只读便携目录）");
            }
            let store = Store::new(&ctx.data_dir);
            let (mut cfg, _) = store.load();
            if let Some(td) = payload.get("trainer_dir").and_then(|v| v.as_str()) {
                let p = PathBuf::from(td);
                if p.is_dir() {
                    cfg.trainer_dir = Some(tm_core::config::DirRef {
                        absolute: p.to_string_lossy().to_string(),
                        portable_rel: None,
                    });
                } else {
                    return err("bad_payload", format!("目录不存在: {td}"));
                }
            }
            // 安装路径列表（C# 安装路径设置/GamePaths.txt 的等价）：整体替换。
            // 与 trainer_dir 不同，这里允许尚不存在的目录（候选搜索路径）。
            if let Some(dirs) = payload.get("install_dirs").and_then(|v| v.as_array()) {
                let mut new_dirs = Vec::new();
                for d in dirs {
                    let s = d.as_str().unwrap_or("").trim();
                    if s.is_empty() {
                        return err("bad_payload", "安装路径不能为空");
                    }
                    new_dirs.push(tm_core::config::DirRef {
                        absolute: s.to_string(),
                        portable_rel: None,
                    });
                }
                cfg.install_dirs = new_dirs;
            }
            store.save(&cfg).map_err(|e| PfError { code: "io".into(), message: e.to_string() })?;
            Ok(json!({ "saved": true }))
        }
        PfApi::TrainerRun => {
            let path = payload.get("path").and_then(|v| v.as_str()).unwrap_or("");
            if path.is_empty() || !Path::new(path).is_file() {
                return err("bad_payload", format!("文件不存在: {path}"));
            }
            let elevate = payload.get("elevate").and_then(|v| v.as_bool()).unwrap_or(false);
            #[cfg(windows)]
            {
                tm_platform::win::shell::run_trainer(path, elevate)
                    .map(|_| json!({ "started": true }))
                    .map_err(|e| PfError { code: "shell".into(), message: e })
            }
            #[cfg(not(windows))]
            {
                let _ = elevate;
                err("unsupported", "非 Windows 平台不支持启动修改器")
            }
        }
        PfApi::ShellOpen => {
            let url = payload.get("url").and_then(|v| v.as_str()).unwrap_or("");
            if !is_whitelisted_url(url) {
                return err("denied", format!("URL 不在白名单: {url}"));
            }
            #[cfg(windows)]
            {
                tm_platform::win::shell::open_url(url)
                    .map(|_| json!({ "opened": true }))
                    .map_err(|e| PfError { code: "shell".into(), message: e })
            }
            #[cfg(not(windows))]
            {
                err("unsupported", "非 Windows 平台不支持打开链接")
            }
        }
        PfApi::PluginList => Ok(json!({
            "plugins": ctx.plugins.iter().map(|(n, p)| json!({ "name": n, "path": p.to_string_lossy() })).collect::<Vec<_>>(),
        })),
    }
}

/// JS 字符串 → PfRequest 信封（pf.call 的入口格式）。
pub fn call_json(
    ctx: &HostCtx,
    tier: Tier,
    api_name: &str,
    payload_json: &str,
) -> String {
    let api: PfApi = match serde_json::from_str(&format!("\"{api_name}\"")) {
        Ok(a) => a,
        Err(_) => {
            return json!({ "ok": false, "error": { "code": "bad_api", "message": format!("未知方法: {api_name}") } }).to_string()
        }
    };
    let payload: Value = serde_json::from_str(payload_json).unwrap_or(json!({}));
    match dispatch(ctx, api, tier, &payload) {
        Ok(data) => json!({ "ok": true, "data": data }).to_string(),
        Err(e) => json!({ "ok": false, "error": { "code": e.code, "message": e.message } }).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_core::plugin_api::FetchError;

    struct Mock;
    impl tm_core::plugin_api::Fetcher for Mock {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Err(FetchError::Network("offline".into()))
        }
        fn get_bytes(&self, _url: &str) -> Result<Vec<u8>, FetchError> {
            Err(FetchError::Network("offline".into()))
        }
    }

    fn ctx(dir: &Path) -> HostCtx {
        HostCtx {
            root: dir.to_path_buf(),
            data_dir: dir.join("data"),
            plugins_dir: dir.join("plugins"),
            writable: true,
            theme: Theme::System,
            trainer_dir: None,
            install_dirs: vec![],
            rows: vec![RowView {
                game: "Elden Ring".into(),
                cn: Some("艾尔登法环".into()),
                platform: Some("Steam".into()),
                size: 2048,
                local_max: chrono::NaiveDate::from_ymd_opt(2026, 12, 1)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap(),
                files: vec![("Trainer.exe".into(), 2048)],
                folder: dir.join("Elden Ring"),
            }],
            steam_installed_count: 1,
            epic_names: vec![],
            custom_dirs: vec![],
            plugins: vec![("demo".into(), dir.join("plugins/demo.js"))],
            fetcher: Arc::new(Mock),
        }
    }

    #[test]
    fn games_list_and_game_get() {
        let dir = std::env::temp_dir().join("tm_host_test1");
        let _ = std::fs::create_dir_all(&dir);
        let c = ctx(&dir);
        let v: Value = serde_json::from_str(&call_json(&c, Tier::Plugin, "GamesList", "{}")).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["data"]["rows"][0]["game"], "Elden Ring");
        assert_eq!(v["data"]["rows"][0]["cn"], "艾尔登法环");

        let v: Value =
            serde_json::from_str(&call_json(&c, Tier::Plugin, "GameGet", r#"{"game":"Elden Ring"}"#)).unwrap();
        assert_eq!(v["data"]["files"][0]["name"], "Trainer.exe");

        let v: Value =
            serde_json::from_str(&call_json(&c, Tier::Plugin, "GameGet", r#"{"game":"Nope"}"#)).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"]["code"], "not_found");
    }

    #[test]
    fn plugin_tier_denies_dangerous() {
        let dir = std::env::temp_dir().join("tm_host_test2");
        let _ = std::fs::create_dir_all(&dir);
        let c = ctx(&dir);
        let v: Value =
            serde_json::from_str(&call_json(&c, Tier::Plugin, "TrainerRun", r#"{"path":"x"}"#)).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"]["code"], "denied");

        let v: Value =
            serde_json::from_str(&call_json(&c, Tier::Settings, "TrainerRun", r#"{"path":"x"}"#)).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"]["code"], "bad_payload");
    }

    #[test]
    fn shell_open_whitelist_and_bad_api() {
        let dir = std::env::temp_dir().join("tm_host_test3");
        let _ = std::fs::create_dir_all(&dir);
        let c = ctx(&dir);
        let v: Value =
            serde_json::from_str(&call_json(&c, Tier::Plugin, "ShellOpen", r#"{"url":"https://evil.com/"}"#)).unwrap();
        assert_eq!(v["error"]["code"], "denied");

        let raw = call_json(&c, Tier::Plugin, "NoSuchApi", "{}");
        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["error"]["code"], "bad_api");
    }

    #[test]
    fn plugin_list_envelope() {
        let dir = std::env::temp_dir().join("tm_host_test4");
        let _ = std::fs::create_dir_all(&dir);
        let c = ctx(&dir);
        let v: Value = serde_json::from_str(&call_json(&c, Tier::Plugin, "PluginList", "{}")).unwrap();
        assert_eq!(v["data"]["plugins"][0]["name"], "demo");
    }

    #[test]
    fn updates_download_is_settings_only() {
        let dir = std::env::temp_dir().join("tm_host_test5");
        std::fs::create_dir_all(dir.join("Elden Ring")).unwrap();
        let mut c = ctx(&dir);
        // 插件层：直接拒绝
        let v: Value = serde_json::from_str(&call_json(&c, Tier::Plugin, "UpdatesDownload", r#"{"game":"Elden Ring"}"#)).unwrap();
        assert_eq!(v["error"]["code"], "denied");
        // 设置层 + 有目录：_fling_updates.txt 不存在 → 没查过更新（Mock 离线不会走到下载）
        c.trainer_dir = Some(dir.clone());
        let v: Value = serde_json::from_str(&call_json(&c, Tier::Settings, "UpdatesDownload", r#"{"game":"Elden Ring"}"#)).unwrap();
        assert_eq!(v["error"]["code"], "no_update");
        // 不存在游戏
        let v: Value = serde_json::from_str(&call_json(&c, Tier::Settings, "UpdatesDownload", r#"{"game":"Nope"}"#)).unwrap();
        assert_eq!(v["error"]["code"], "not_found");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn covers_fetch_requires_trainer_dir() {
        let dir = std::env::temp_dir().join("tm_host_test6");
        let _ = std::fs::create_dir_all(&dir);
        let mut c = ctx(&dir);
        // 无修改器目录 → not_found（插件层允许 CoversFetch，但缺目录做不了）
        let v: Value = serde_json::from_str(&call_json(&c, Tier::Plugin, "CoversFetch", "{}")).unwrap();
        assert_eq!(v["error"]["code"], "not_found");
        c.trainer_dir = Some(dir.clone());
        // 有目录但游戏列表为空（Mock 离线也不会发请求）
        let v: Value = serde_json::from_str(&call_json(&c, Tier::Plugin, "CoversFetch", r#"{"games":[]}"#)).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["data"]["done"], 0);
    }
}