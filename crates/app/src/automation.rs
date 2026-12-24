//! CLI ↔ GUI 命名管道自动化（契约 §5）。
//! 服务端跑在 GUI 进程的工作线程（`serve` 循环），CLI 子命令发一条 JSON、
//! 收一条 JSON。请求处理全部在服务端线程执行，允许做网络与磁盘 IO。
//! 报文形如 `{"cmd":"ping","args":{}}` → `{"ok":true,...}` 或 `{"ok":false,"error":"..."}`。
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use tm_core::config::{DirRef, Store};
use tm_core::detect::{detect, parse_game_paths};
use tm_core::game_names::{builtin_cn_map, lookup_cn};
use tm_core::marks::{parse_marks, render_marks};
use tm_core::model::{BadgeKind, FlingInfo, ScanSnapshot, UNSORTED};
use tm_core::portable::{resolve_dir, Portable};
use tm_platform::win::detect::{epic_installed_names, steam_installed_appids};
use tm_platform::win::pipe::{pipe_name, PipeServer};

use crate::{http, library, updates};

/// 服务端上下文：路径根全部由 portable + 配置派生，且**每次请求重读配置**，
/// 让 set-dir 的改动立即生效（GUI 自己的内存副本以重启为准）。
pub struct AutoCtx {
    pub portable: Portable,
    pub store: Store,
    pub writable: bool,
}

impl AutoCtx {
    /// 当前修改器目录（配置双形态解析；未设置返回 None）。
    fn trainer_dir(&self) -> Option<PathBuf> {
        let (cfg, _) = self.store.load();
        cfg.trainer_dir.as_ref().and_then(|r| {
            resolve_dir(
                Path::new(&r.absolute),
                r.portable_rel.as_deref().map(Path::new),
                &self.portable.root,
            )
        })
    }
}

/// 本实例的管道全名。
pub fn pipe_name_for(portable: &Portable) -> String {
    pipe_name(&portable.instance_hash())
}

/// canonicalize 在 Windows 会加 `\\?\` 前缀；展示与配置一律用干净形态。
pub(crate) fn clean_path(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    match s.strip_prefix(r"\\?\") {
        Some(rest) => rest.to_string(),
        None => s,
    }
}

/// GUI 进程调用：起管道服务端线程。创建失败（已有实例等）只提示不致命。
pub fn spawn_server(ctx: AutoCtx) {
    let name = pipe_name_for(&ctx.portable);
    std::thread::spawn(move || {
        let srv = PipeServer::new(name);
        if let Err(e) = srv.serve(move |req| dispatch(&ctx, req)) {
            eprintln!("管道服务端未启动：{e}");
        }
    });
}

// ---------- 服务端分发 ----------

pub fn dispatch(ctx: &AutoCtx, req: &[u8]) -> Vec<u8> {
    let v: Value = serde_json::from_slice(req)
        .unwrap_or_else(|_| json!({"ok": false, "error": "请求不是合法 JSON"}));
    let resp = handle(ctx, &v).unwrap_or_else(|e| json!({"ok": false, "error": e}));
    serde_json::to_vec(&resp)
        .unwrap_or_else(|_| br#"{"ok":false,"error":"serialize failed"}"#.to_vec())
}

fn handle(ctx: &AutoCtx, v: &Value) -> Result<Value, String> {
    let cmd = v.get("cmd").and_then(|c| c.as_str()).unwrap_or("");
    let args = v.get("args").cloned().unwrap_or(Value::Null);
    match cmd {
        "ping" => Ok(json!({
            "ok": true,
            "version": env!("CARGO_PKG_VERSION"),
            "portable_root": clean_path(&ctx.portable.root),
            "writable": ctx.writable,
            "trainer_dir": ctx.trainer_dir().map(|p| clean_path(&p)),
        })),
        "scan" => cmd_scan(ctx),
        "list-outdated" => cmd_list_outdated(ctx),
        "check-updates" => cmd_check_updates(ctx, &args),
        "download" => cmd_download(ctx, &args),
        "set-dir" => cmd_set_dir(ctx, &args),
        other => Err(format!("未知命令：{other}")),
    }
}

fn cmd_scan(ctx: &AutoCtx) -> Result<Value, String> {
    let dir = ctx
        .trainer_dir()
        .ok_or("尚未设置修改器目录，请先运行：TrainerManager set-dir --trainer-dir <路径>")?;
    let rows = library::scan(&dir);
    let games: Vec<Value> = rows
        .iter()
        .map(|g| json!({"game": g.game, "files": g.entries.len(), "size": g.total_size()}))
        .collect();
    Ok(json!({"ok": true, "scanned": rows.len(), "games": games}))
}

fn fling_cache_path(dir: &Path) -> PathBuf {
    dir.join("_fling_updates.txt")
}

fn load_fling(dir: &Path) -> BTreeMap<String, FlingInfo> {
    std::fs::read_to_string(fling_cache_path(dir))
        .ok()
        .map(|t| updates::load_fling_cache_from_text(&t))
        .unwrap_or_default()
}

/// 有更新且用户未看过的条目（与主界面"更新"胶囊同一判定来源）。
fn outdated(cache: &BTreeMap<String, FlingInfo>) -> Vec<Value> {
    cache
        .iter()
        .filter(|(_, i)| i.has_update && !i.seen)
        .map(|(g, i)| json!({
            "game": g,
            "date": i.modified.map(|m| m.format("%Y-%m-%d").to_string()),
            "link": i.link,
        }))
        .collect()
}

fn cmd_list_outdated(ctx: &AutoCtx) -> Result<Value, String> {
    let dir = ctx.trainer_dir().ok_or("尚未设置修改器目录")?;
    let cache = load_fling(&dir);
    Ok(json!({"ok": true, "outdated": outdated(&cache), "total_cached": cache.len()}))
}

/// 平台检测快照（与主界面启动时的构建一致；纯文件 IO，开销可接受）。
fn build_snap(ctx: &AutoCtx) -> ScanSnapshot {
    let mut snap = ScanSnapshot::default();
    snap.steam_installed_ids = steam_installed_appids();
    snap.epic_names = epic_installed_names().into_iter().collect();
    if let Some(dir) = ctx.trainer_dir() {
        if let Ok(text) = std::fs::read_to_string(dir.join("GamePaths.txt")) {
            snap.custom_dirs = parse_game_paths(&text, |p| p.is_dir())
                .into_iter()
                .map(PathBuf::from)
                .collect();
            // C# DetectPlatforms 2748：一级子目录名展开（PC 标记匹配用）
            snap.pc_dirs = tm_platform::win::detect::custom_root_dirs(&snap.custom_dirs);
        }
    }
    snap
}

fn cmd_check_updates(ctx: &AutoCtx, args: &Value) -> Result<Value, String> {
    let dir = ctx
        .trainer_dir()
        .ok_or("尚未设置修改器目录，请先运行 set-dir")?;
    let installed_only = args.get("installed_only").and_then(|b| b.as_bool()).unwrap_or(false);
    let fetcher = http::HttpFetcher::new().map_err(|e| format!("网络初始化失败：{e}"))?;

    // 中文名 + appid 缓存 + 平台快照（installed_only 过滤用，与主界面同源）
    let (cfg, _) = ctx.store.load();
    let builtin = builtin_cn_map();
    let today = chrono::Local::now().date_naive();
    let steam_cache: BTreeMap<String, String> = std::fs::read_to_string(dir.join("_steam_apps.txt"))
        .ok()
        .map(|t| updates::load_steam_appids_text(&t, &today.format("%Y-%m-%d").to_string()))
        .unwrap_or_default();
    let snap = build_snap(ctx);
    let rows = library::scan(&dir);

    let mut items = Vec::new();
    for g in &rows {
        if g.game == UNSORTED {
            continue;
        }
        let cn: Option<String> = lookup_cn(&cfg.game_names, &g.game)
            .or_else(|| lookup_cn(&builtin, &g.game))
            .map(|s| s.trim().to_string());
        if installed_only && detect(&g.game, cn.as_deref(), steam_cache.get(&g.game).map(|s| s.as_str()), &snap).is_none() {
            continue; // C# ShowUpdateOptionsMenu installedOnly：跳过未安装游戏
        }
        items.push(updates::CheckItem {
            game: g.game.clone(),
            local_max: g.entries.iter().map(|e| e.modified).max().unwrap_or_else(|| chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap()),
        });
    }
    if items.is_empty() {
        return Ok(json!({"ok": true, "checked": 0, "outdated": []}));
    }

    let map = updates::check_updates(&fetcher, &items);
    // 合并进缓存（seen 以旧值为准），可写时落盘 —— 与主界面工作线程同一逻辑
    let mut cache = load_fling(&dir);
    for (game, info) in map {
        let mut info = info;
        if let Some(old) = cache.get(&game) {
            info.seen = info.seen || old.seen;
        }
        cache.insert(game, info);
    }
    if ctx.writable {
        let _ = std::fs::write(fling_cache_path(&dir), updates::render_fling_cache(&cache));
    }
    Ok(json!({"ok": true, "checked": items.len(), "outdated": outdated(&cache)}))
}

fn cmd_download(ctx: &AutoCtx, args: &Value) -> Result<Value, String> {
    let dir = ctx
        .trainer_dir()
        .ok_or("尚未设置修改器目录，请先运行 set-dir")?;
    let mut cache = load_fling(&dir);
    if cache.is_empty() {
        return Err("还没有任何更新检查记录，请先运行：TrainerManager check-updates".to_string());
    }
    let fetcher = http::HttpFetcher::new().map_err(|e| format!("网络初始化失败：{e}"))?;

    // 目标选择：--game 指定一个；--all-outdated 取全部"有更新未看过"
    let targets: Vec<(String, String)> = if let Some(game) = args.get("game").and_then(|g| g.as_str()) {
        let info = cache.get(game).ok_or(format!("没有找到游戏「{game}」的更新记录"))?;
        vec![(game.to_string(), info.link.clone())]
    } else if args.get("all_outdated").and_then(|b| b.as_bool()).unwrap_or(false) {
        cache
            .iter()
            .filter(|(_, i)| i.has_update && !i.seen)
            .map(|(g, i)| (g.clone(), i.link.clone()))
            .collect()
    } else {
        return Err("请指定 --game <游戏名> 或 --all-outdated".to_string());
    };

    // 落盘目录 = 各游戏修改器文件夹（与主界面下载行为一致）
    let rows = library::scan(&dir);
    let folder_of = |game: &str| -> Option<PathBuf> {
        rows.iter()
            .find(|g| g.game == game)
            .and_then(|g| g.entries.first())
            .and_then(|e| e.path.parent())
            .map(|p| p.to_path_buf())
    };

    let mut downloaded = Vec::new();
    let mut failed = Vec::new();
    for (game, link) in &targets {
        let Some(folder) = folder_of(game) else {
            failed.push(json!({"game": game, "reason": "找不到该游戏的修改器文件夹"}));
            continue;
        };
        match updates::download_latest(&fetcher, link, &folder) {
            Ok(dl) => {
                // 成功：has_update=false、seen=true（C# DownloadLatest 收尾语义），
                // 并记 "upd" 徽章（主界面显示"更新"胶囊）
                if let Some(info) = cache.get_mut(game) {
                    info.has_update = false;
                    info.seen = true;
                }
                let today = chrono::Local::now().date_naive();
                let marks_path = dir.join("_recent_marks.txt");
                let mut marks = std::fs::read_to_string(&marks_path)
                    .ok()
                    .map(|t| parse_marks(&t))
                    .unwrap_or_default();
                marks.insert(game.clone(), (BadgeKind::Upd, today));
                if ctx.writable {
                    let _ = std::fs::write(&marks_path, render_marks(&marks));
                }
                downloaded.push(json!({
                    "game": game,
                    "file": dl.file_name,
                    "folder": clean_path(&dl.folder),
                }));
            }
            Err(e) => failed.push(json!({"game": game, "reason": e})),
        }
    }
    if ctx.writable {
        let _ = std::fs::write(fling_cache_path(&dir), updates::render_fling_cache(&cache));
    }
    Ok(json!({"ok": true, "downloaded": downloaded, "failed": failed}))
}

fn cmd_set_dir(ctx: &AutoCtx, args: &Value) -> Result<Value, String> {
    let (mut cfg, _) = ctx.store.load();
    let mut changed = false;

    if let Some(td) = args.get("trainer_dir").and_then(|v| v.as_str()) {
        let p = PathBuf::from(td);
        if !p.is_dir() {
            return Err(format!("目录不存在：{td}"));
        }
        let abs = p.canonicalize().map_err(|e| format!("路径解析失败：{e}"))?;
        cfg.trainer_dir = Some(dir_ref(&abs, &ctx.portable));
        changed = true;
    }
    if let Some(list) = args.get("install_dirs").and_then(|v| v.as_array()) {
        let mut dirs = Vec::new();
        for d in list {
            let Some(s) = d.as_str() else { continue };
            let p = PathBuf::from(s);
            if !p.is_dir() {
                return Err(format!("安装目录不存在：{s}"));
            }
            let abs = p.canonicalize().map_err(|e| format!("路径解析失败：{e}"))?;
            dirs.push(dir_ref(&abs, &ctx.portable));
        }
        cfg.install_dirs = dirs;
        changed = true;
    }
    if !changed {
        return Err("请指定 --trainer-dir 或 --install-dirs".to_string());
    }
    if !ctx.writable {
        return Err("便携目录不可写，无法保存配置".to_string());
    }
    ctx.store.save(&cfg).map_err(|e| format!("保存配置失败：{e}"))?;
    Ok(json!({
        "ok": true,
        "trainer_dir": cfg.trainer_dir.as_ref().map(|r| {
            // 回显也用干净形态（配置里存的已是 clean 后的）
            r.absolute.clone()
        }),
        "note": "配置已保存；已打开的主界面重启后生效",
    }))
}

/// 绝对路径 + 便携相对路径双形态（盘符漂移容错，契约 §3）。
pub(crate) fn dir_ref(abs: &Path, portable: &Portable) -> DirRef {
    // root 也做规范化：Temp 目录经符号链接/大小写差异时 strip_prefix 才能命中
    let root = portable
        .root
        .canonicalize()
        .unwrap_or_else(|_| portable.root.clone());
    let portable_rel = abs
        .strip_prefix(&root)
        .ok()
        .map(|rel| {
            rel.components()
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .collect::<Vec<_>>()
                .join("/")
        })
        .filter(|s| !s.is_empty());
    DirRef {
        absolute: clean_path(abs),
        portable_rel,
    }
}

// ---------- 客户端 ----------
// （连接/重试/自动拉起逻辑在 main.rs 的 cli_request：需要按错误码决定是否
//   拉起 serve，且各命令超时不同，故不放这里。）

/// CLI 输出一段人类可读摘要（各命令的展示层集中在这，main.rs 保持薄）。
pub fn format_response(cmd: &str, v: &Value) -> Result<String, String> {
    let ok = v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false);
    let err = v.get("error").and_then(|e| e.as_str()).unwrap_or("未知错误");
    if !ok {
        return Err(err.to_string());
    }
    let mut out = String::new();
    match cmd {
        "ping" => {
            out.push_str(&format!("实例运行中，版本 v{}\n", v["version"].as_str().unwrap_or("?")));
            out.push_str(&format!("便携根目录：{}\n", v["portable_root"].as_str().unwrap_or("?")));
            out.push_str(&format!(
                "可写：{}\n修改器目录：{}",
                if v["writable"].as_bool().unwrap_or(false) { "是" } else { "否" },
                v["trainer_dir"].as_str().unwrap_or("（未设置）")
            ));
        }
        "scan" => {
            out.push_str(&format!("共扫描到 {} 个游戏：\n", v["scanned"].as_u64().unwrap_or(0)));
            for g in v["games"].as_array().into_iter().flatten() {
                out.push_str(&format!(
                    "  {}（{} 个文件，{}）\n",
                    g["game"].as_str().unwrap_or("?"),
                    g["files"].as_u64().unwrap_or(0),
                    tm_core::naming::format_size(g["size"].as_u64().unwrap_or(0))
                ));
            }
        }
        "list-outdated" => {
            let list = v["outdated"].as_array();
            if list.map(|l| l.is_empty()).unwrap_or(true) {
                out = "没有待处理的更新（可先运行 check-updates）。".to_string();
            } else {
                out.push_str("以下游戏有更新：\n");
                for g in list.into_iter().flatten() {
                    out.push_str(&format!(
                        "  {}（{}）\n    {}\n",
                        g["game"].as_str().unwrap_or("?"),
                        g["date"].as_str().filter(|s| !s.is_empty()).unwrap_or("日期未知"),
                        g["link"].as_str().unwrap_or("?")
                    ));
                }
            }
        }
        "check-updates" => {
            let n = v["checked"].as_u64().unwrap_or(0);
            out.push_str(&format!("已检查 {n} 个游戏。\n"));
            let list = v["outdated"].as_array();
            if list.map(|l| l.is_empty()).unwrap_or(true) {
                out.push_str("没有发现新版本。");
            } else {
                out.push_str("以下游戏有更新（可用 download 获取）：\n");
                for g in list.into_iter().flatten() {
                    out.push_str(&format!(
                        "  {}（{}）\n",
                        g["game"].as_str().unwrap_or("?"),
                        g["date"].as_str().filter(|s| !s.is_empty()).unwrap_or("日期未知")
                    ));
                }
            }
        }
        "download" => {
            for d in v["downloaded"].as_array().into_iter().flatten() {
                out.push_str(&format!(
                    "已下载 {} → {}\n",
                    d["game"].as_str().unwrap_or("?"),
                    d["file"].as_str().unwrap_or("?")
                ));
                out.push_str(&format!("  保存到：{}\n", d["folder"].as_str().unwrap_or("?")));
            }
            for f in v["failed"].as_array().into_iter().flatten() {
                out.push_str(&format!(
                    "下载失败 {}：{}\n",
                    f["game"].as_str().unwrap_or("?"),
                    f["reason"].as_str().unwrap_or("?")
                ));
            }
            if v["downloaded"].as_array().map(|a| a.is_empty()).unwrap_or(true)
                && v["failed"].as_array().map(|a| a.is_empty()).unwrap_or(true)
            {
                out.push_str("没有需要下载的内容。");
            }
        }
        "set-dir" => {
            out.push_str(&format!(
                "修改器目录已设置：{}\n{}",
                v["trainer_dir"].as_str().unwrap_or("?"),
                v["note"].as_str().unwrap_or("")
            ));
        }
        _ => {}
    }
    Ok(out.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "tm_auto_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn ctx_at(root: PathBuf) -> AutoCtx {
        AutoCtx {
            portable: Portable::new(root.clone()),
            store: Store::new(root.join("data")),
            writable: true,
        }
    }

    #[test]
    fn dispatch_ping_and_unknown() {
        let root = temp("ping");
        let ctx = ctx_at(root.clone());
        let r: Value = serde_json::from_slice(&dispatch(&ctx, br#"{"cmd":"ping"}"#)).unwrap();
        assert_eq!(r["ok"], true);
        assert!(r["version"].as_str().is_some());
        let r2: Value = serde_json::from_slice(&dispatch(&ctx, br#"{"cmd":"nope"}"#)).unwrap();
        assert_eq!(r2["ok"], false);
        assert!(r2["error"].as_str().unwrap().contains("未知命令"));
        let r3: Value = serde_json::from_slice(&dispatch(&ctx, b"not json")).unwrap();
        assert_eq!(r3["ok"], false);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn set_dir_and_scan_roundtrip() {
        let root = temp("setdir");
        let games = root.join("修改器");
        std::fs::create_dir_all(games.join("Hollow Knight")).unwrap();
        std::fs::write(
            games.join("Hollow Knight").join("trainer.zip"),
            vec![0u8; 2048],
        )
        .unwrap();
        let ctx = ctx_at(root.clone());
        let r: Value = serde_json::from_slice(&dispatch(
            &ctx,
            &serde_json::to_vec(&json!({"cmd":"set-dir","args":{"trainer_dir": games.to_string_lossy()}})).unwrap(),
        ))
        .unwrap();
        assert_eq!(r["ok"], true, "{r}");
        // 目录在便携根之下 → 记录 portable_rel（盘符漂移容错）
        let (cfg, _) = ctx.store.load();
        assert!(cfg.trainer_dir.unwrap().portable_rel.is_some());

        let r2: Value = serde_json::from_slice(&dispatch(&ctx, br#"{"cmd":"scan"}"#)).unwrap();
        assert_eq!(r2["ok"], true);
        assert_eq!(r2["scanned"], 1);
        assert_eq!(r2["games"][0]["game"], "Hollow Knight");

        // list-outdated：无缓存 → 空列表而非报错
        let r3: Value = serde_json::from_slice(&dispatch(&ctx, br#"{"cmd":"list-outdated"}"#)).unwrap();
        assert_eq!(r3["outdated"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dir_ref_under_root_gets_rel() {
        let root = temp("dirref");
        let sub = root.join("修改器");
        std::fs::create_dir_all(&sub).unwrap();
        let p = Portable::new(root.clone());
        let r = dir_ref(&sub.canonicalize().unwrap(), &p);
        assert_eq!(r.portable_rel.as_deref(), Some("修改器"));
        let outside = dir_ref(Path::new("C:\\Windows"), &p);
        assert_eq!(outside.portable_rel, None);
        let _ = std::fs::remove_dir_all(&root);
    }
}