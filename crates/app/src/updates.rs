//! FLiNG 更新检查与本地缓存（C# `FetchFlingInfo` 3159 / `CheckUpdates` 3089 /
//! `LoadFlingCache` 3035 / `_steam_apps.txt` 2428 / `DownloadLatest` 3264 /
//! `PruneNegativeCache` 2618）。
//! 纯逻辑全部在 tm-core（fling.rs），这里只做 IO 与编排。
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::NaiveDateTime;

use tm_core::fling::{guess_extension, has_update, parse_attachment_links, parse_fling_cache, parse_fling_posts};
use tm_core::model::FlingInfo;
use tm_core::naming::sanitize_download_name;
use tm_core::plugin_api::Fetcher;

/// 待检查项：游戏名 + 本地最新修改时间（2 天阈值比对基准）。
pub struct CheckItem {
    pub game: String,
    pub local_max: NaiveDateTime,
}

/// FLiNG 搜索接口（C# 3163 的 URL 原样搬运）。
pub fn search_url(game: &str) -> String {
    format!(
        "https://flingtrainer.com/wp-json/wp/v2/posts?search={}&per_page=8&_fields=id,title,link,modified",
        percent_encode(game)
    )
}

/// 最小 percent-encode（游戏名里的空格/中文/符号；C# `Uri.EscapeDataString` 语义近似）。
pub fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 逐游戏检查（同步，工作线程调用）。单游戏失败不影响其余。
pub fn check_updates(fetcher: &dyn Fetcher, items: &[CheckItem]) -> BTreeMap<String, FlingInfo> {
    let mut out = BTreeMap::new();
    for it in items {
        if tm_core::naming::fling_normalize(&it.game).is_empty() {
            continue;
        }
        let Ok(json) = fetcher.get_text(&search_url(&it.game)) else {
            continue;
        };
        let Some(mut info) = parse_fling_posts(&json, &it.game) else {
            continue;
        };
        info.has_update = info
            .modified
            .map(|m| has_update(m, it.local_max))
            .unwrap_or(false);
        out.insert(it.game.clone(), info);
    }
    out
}

// ---------- _fling_updates.txt 缓存 ----------

pub fn load_fling_cache_from_text(text: &str) -> BTreeMap<String, FlingInfo> {
    parse_fling_cache(tm_core::naming::strip_bom(text)).into_iter().collect()
}

/// 行格式：`game\t0|1\t yyyy-MM-dd\tlink\t0|1`（与 C# `LoadFlingCache` 列序一致）。
pub fn render_fling_cache(map: &BTreeMap<String, FlingInfo>) -> String {
    map.iter()
        .map(|(g, i)| {
            let mod_s = i
                .modified
                .map(|m| m.format("%Y-%m-%d").to_string())
                .unwrap_or_default();
            format!(
                "{}\t{}\t{}\t{}\t{}",
                g,
                if i.has_update { 1 } else { 0 },
                mod_s,
                i.link.replace('/', "\\/"),
                if i.seen { 1 } else { 0 }
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------- _steam_apps.txt 缓存（C# 2593） ----------

/// 读取 appid 缓存：负缓存（"-"）只在当天有效。
pub fn load_steam_appids_text(text: &str, today: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let text = tm_core::naming::strip_bom(text);
    for line in text.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() < 2 {
            continue;
        }
        if p[1] == "-" {
            if p.len() >= 3 && p[2] == today {
                map.insert(p[0].to_string(), "-".to_string());
            }
            continue;
        }
        map.insert(p[0].to_string(), p[1].to_string());
    }
    map
}

/// 行格式与 C# 2701 一致：`game\tappid\ttoday`（正缓存的日期列读取时忽略，
/// 负缓存 "-" 靠它做当日有效性判断）。
pub fn render_steam_appids(map: &BTreeMap<String, String>, today: &str) -> String {
    map.iter()
        .map(|(g, id)| format!("{g}\t{id}\t{today}"))
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------- 负缓存清理（C# `PruneNegativeCache` 2618，btnRefresh 时调用） ----------

/// 删除 `_steam_apps.txt` 里所有 appid 列为 "-" 的行。
/// 返回写回内容（含末尾换行；调用方负责 UTF8 BOM，C# 用 `UTF8Encoding(true)`）。
pub fn prune_negative(text: &str) -> String {
    let keep: Vec<&str> = text
        .lines()
        .filter(|line| {
            let p: Vec<&str> = line.split('\t').collect();
            !(p.len() >= 2 && p[1] == "-")
        })
        .collect();
    if keep.is_empty() {
        return String::new();
    }
    let mut out = keep.join("\n");
    out.push('\n');
    out
}

// ---------- 下载最新修改器（C# `DownloadLatest` 3264） ----------

/// 下载成功的结果：落盘路径、文件名、所在文件夹（弹窗与 MarkRecent 用）。
#[derive(Debug, Clone)]
pub struct DownloadedFile {
    pub out_path: PathBuf,
    pub file_name: String,
    pub folder: PathBuf,
}

/// 完整下载流程（同步，工作线程调用；错误文案与 C# 弹窗一致）：
/// 帖子页 → 附件链接 → 最大日期 → sanitize 文件名 → get_bytes_ref（referer=帖子页）
/// → <100 字节视为失败 → 魔数纠正扩展名。
/// 成功后 has_update=false / SaveFlingCache / MarkRecent 由调用方（host）处理。
/// 差异说明：C# 用 curl 落盘后再检查大小，失败时会留下小文件；这里先检查再落盘，
/// 失败不产生垃圾文件（用户可见行为一致）。
pub fn download_latest(fetcher: &dyn Fetcher, link: &str, folder: &Path) -> Result<DownloadedFile, String> {
    if link.is_empty() {
        return Err("该游戏还没有检查过更新，请先点击“游戏修改器更新”。".to_string());
    }
    let html = fetcher
        .get_text(link)
        .map_err(|e| format!("下载出错：{e}\n可以右键“打开 FLiNG 修改器页面”手动下载。"))?;
    let files = parse_attachment_links(&html);
    if files.is_empty() {
        return Err("页面上没有解析到下载文件，可能页面结构有变化，请右键“打开 FLiNG 修改器页面”手动下载。".to_string());
    }
    // C# 3305-3307：取日期最大者（`ff.Date > best.Date`，无日期视为最小，先到先得）
    let mut best = &files[0];
    for ff in &files[1..] {
        if ff.date > best.date {
            best = ff;
        }
    }
    let safe_name = sanitize_download_name(&best.title);
    let out_path = folder.join(&safe_name);
    let bytes = fetcher
        .get_bytes_ref(&best.url, Some(link))
        .map_err(|e| format!("下载出错：{e}\n可以右键“打开 FLiNG 修改器页面”手动下载。"))?;
    if bytes.len() < 100 {
        return Err("下载失败，请右键“打开 FLiNG 修改器页面”手动下载。".to_string());
    }
    std::fs::write(&out_path, &bytes)
        .map_err(|e| format!("下载出错：{e}\n可以右键“打开 FLiNG 修改器页面”手动下载。"))?;
    // FLiNG 文件名自带多个点，扩展名不是 exe/zip/rar/7z 时按魔数纠正（C# 3334-3343）
    // 注意 C# `Path.GetExtension` 带前导点，Rust 的 `extension()` 不带，这里补上。
    let cur_ext = out_path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let mut final_path = out_path.clone();
    if !matches!(cur_ext.as_str(), ".exe" | ".zip" | ".rar" | ".7z") {
        if let Some(ext) = guess_extension(&bytes) {
            // C# 3341：`File.Move(outPath, outPath + ext)` —— 直接在完整文件名后追加
            let mut s = out_path.as_os_str().to_os_string();
            s.push(ext);
            let renamed = PathBuf::from(s);
            if std::fs::rename(&out_path, &renamed).is_ok() {
                final_path = renamed;
            }
        }
    }
    let file_name = final_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    Ok(DownloadedFile { out_path: final_path, file_name, folder: folder.to_path_buf() })
}

// ---------- FLiNG 信息对话框（C# ShowFlingInfo 3456 的加载与下载编排） ----------

/// 一次页面加载的结果（C# `load(q)` 3682-3752 工作线程段的产出）。
pub struct FlingPageResult {
    /// 原始查询词（缓存键；C# `flingInfo[q]` 用原始词，不是规范化名）。
    pub q: String,
    /// 搜索命中的帖子（None = 没匹配到，或链接模式直达）。
    pub info: Option<FlingInfo>,
    /// 帖子页链接（空 = 没找到匹配页面）。
    pub link: String,
    /// 附件文件列表（C# `FetchFlingFiles` 3223）。
    pub files: Vec<tm_core::model::FlingFile>,
}

/// 加载 FLiNG 页面（同步，工作线程调用）。q 以 http 开头 → 链接模式直达；
/// 否则按搜索接口匹配帖子再抓附件页（C# 3694-3712 顺序）。
/// 任何一步失败都表现为 link 为空 → 上层显示"没有找到"文案。
pub fn load_fling_page(fetcher: &dyn Fetcher, q: &str) -> FlingPageResult {
    let q = q.trim();
    let mut info = None;
    let mut link = String::new();
    if q.to_ascii_lowercase().starts_with("http") {
        link = q.to_string();
    } else if let Ok(json) = fetcher.get_text(&search_url(q)) {
        if let Some(fi) = parse_fling_posts(&json, q) {
            link = fi.link.clone();
            info = Some(fi);
        }
    }
    let files = if link.is_empty() {
        Vec::new()
    } else {
        fetcher
            .get_text(&link)
            .map(|html| parse_attachment_links(&html))
            .unwrap_or_default()
    };
    FlingPageResult { q: q.to_string(), info, link, files }
}

/// 魔数纠正扩展名 + 取最终文件名（C# 3334-3343 `FixTrainerExt`；
/// 从 `download_latest` 抽出共用）。
fn fix_extension(bytes: &[u8], out_path: &Path) -> PathBuf {
    let cur_ext = out_path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    if !matches!(cur_ext.as_str(), ".exe" | ".zip" | ".rar" | ".7z") {
        if let Some(ext) = guess_extension(bytes) {
            let mut s = out_path.as_os_str().to_os_string();
            s.push(ext);
            let renamed = PathBuf::from(s);
            if std::fs::rename(out_path, &renamed).is_ok() {
                return renamed;
            }
        }
    }
    out_path.to_path_buf()
}

/// 下载 FLiNG 信息对话框里点选的文件（C# `download` 3554-3680 的
/// `DownloadFileCore` 段；文件夹已由调用方解析/创建好）。
/// 错误文案对齐 C#："下载超时" / "下载的文件无效"（超时判定基于 reqwest
/// 报错串而非 curl 退出码，偏差记提交信息）。
pub fn download_file(
    fetcher: &dyn Fetcher,
    url: &str,
    referer: Option<&str>,
    folder: &Path,
    title: &str,
) -> Result<DownloadedFile, String> {
    let mut safe = sanitize_download_name(title);
    if safe.is_empty() {
        safe = "Trainer-FLiNG".to_string();
    }
    let out_path = folder.join(&safe);
    let bytes = fetcher.get_bytes_ref(url, referer).map_err(|e| {
        let m = e.to_string();
        if m.contains("timed out") {
            "下载超时".to_string()
        } else {
            format!("下载出错：{m}")
        }
    })?;
    if bytes.len() < 100 {
        return Err("下载的文件无效".to_string());
    }
    std::fs::write(&out_path, &bytes).map_err(|e| format!("写入失败：{e}"))?;
    let final_path = fix_extension(&bytes, &out_path);
    let file_name = final_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    Ok(DownloadedFile { out_path: final_path, file_name, folder: folder.to_path_buf() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use tm_core::plugin_api::FetchError;

    struct Mock;
    impl Fetcher for Mock {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Ok(SAMPLE.to_string())
        }
        fn get_bytes(&self, _url: &str) -> Result<Vec<u8>, FetchError> {
            Err(FetchError::Network("no".into()))
        }
    }

    const SAMPLE: &str = r#"{"posts":[
    {"id":1,"title":{"rendered":"Hollow Knight Trainer"},"link":"https:\/\/flingtrainer.com\/hk\/","modified":"2026-12-20T10:00:00"},
    {"id":2,"title":{"rendered":"Something Else"},"link":"https:\/\/flingtrainer.com\/x\/","modified":"2026-12-19T10:00:00"}]}"#;

    #[test]
    fn check_updates_two_day_rule() {
        let local = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap().and_hms_opt(0, 0, 0).unwrap();
        let items = vec![CheckItem { game: "Hollow Knight".into(), local_max: local }];
        let map = check_updates(&Mock, &items);
        let info = &map["Hollow Knight"];
        // 12-20 比 12-10 晚 10 天 > 2 天 → 有新版本
        assert!(info.has_update);
        assert_eq!(info.link, "https://flingtrainer.com/hk/");
    }

    #[test]
    fn check_updates_within_two_days() {
        let local = NaiveDate::from_ymd_opt(2026, 12, 19).unwrap().and_hms_opt(0, 0, 0).unwrap();
        let items = vec![CheckItem { game: "Hollow Knight".into(), local_max: local }];
        let map = check_updates(&Mock, &items);
        assert!(!map["Hollow Knight"].has_update);
    }

    #[test]
    fn fling_cache_roundtrip() {
        let mut m = BTreeMap::new();
        m.insert(
            "Hollow Knight".to_string(),
            FlingInfo {
                link: "https://flingtrainer.com/hk/".into(),
                has_update: true,
                seen: false,
                modified: Some(NaiveDate::from_ymd_opt(2026, 12, 20).unwrap().and_hms_opt(0, 0, 0).unwrap()),
            },
        );
        let text = render_fling_cache(&m);
        let back = parse_fling_cache(&text).into_iter().collect::<BTreeMap<_, _>>();
        assert_eq!(back["Hollow Knight"], m["Hollow Knight"]);
    }

    #[test]
    fn steam_negative_cache_daily() {
        let text = "A\t-\t2026-12-20\nB\t236850\nC\t-\t2026-12-01\n";
        let m = load_steam_appids_text(text, "2026-12-20");
        assert_eq!(m.get("A").map(|s| s.as_str()), Some("-"));
        assert_eq!(m.get("B").map(|s| s.as_str()), Some("236850"));
        assert!(!m.contains_key("C")); // 过期负缓存丢弃
    }

    #[test]
    fn prune_negative_drops_dash_lines() {
        let text = "A\t-\t2026-12-20\nB\t236850\t2026-12-20\nC\t-\t2026-12-01\n";
        assert_eq!(prune_negative(text), "B\t236850\t2026-12-20\n");
        assert_eq!(prune_negative("A\t-\tx\n"), "");
        assert_eq!(prune_negative(""), "");
    }

    struct DLMock {
        bytes: Vec<u8>,
        no_files: bool,
        small: bool,
        /// 附件标题以 .zip 结尾（验证已是合法扩展名时不改名）
        zip_title: bool,
    }

    impl Fetcher for DLMock {
        fn get_text(&self, url: &str) -> Result<String, FetchError> {
            assert!(url.ends_with("/hk/"));
            if self.no_files {
                return Ok("<html>no attachments</html>".to_string());
            }
            let title2 = if self.zip_title { "Hollow.Knight.Trainer.v2.zip" } else { "Hollow.Knight.Trainer.v2" };
            Ok(format!(r#"<div>
<a class="attachment-link" href="https://dl.example.com/old.zip" title="Hollow.Knight.Trainer.v1">updated 2026-01-01</a>
<a class="attachment-link" href="https://dl.example.com/new.zip" title="{title2}">updated 2026-06-01</a>
</div>"#))
        }
        fn get_bytes(&self, _url: &str) -> Result<Vec<u8>, FetchError> {
            Err(FetchError::Network("use get_bytes_ref".into()))
        }
        fn get_bytes_ref(&self, url: &str, referer: Option<&str>) -> Result<Vec<u8>, FetchError> {
            assert!(url.starts_with("https://dl.example.com/new.zip"));
            assert_eq!(referer, Some("https://flingtrainer.com/hk/"));
            if self.small {
                return Ok(vec![0u8; 10]);
            }
            Ok(self.bytes.clone())
        }
    }

    fn zip_like() -> Vec<u8> {
        let mut v = vec![b'P', b'K'];
        v.extend(std::iter::repeat(b'x').take(200));
        v
    }

    #[test]
    fn download_latest_picks_max_date_and_fixes_ext() {
        let d = std::env::temp_dir().join(format!("tm_dl_ok_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let m = DLMock { bytes: zip_like(), no_files: false, small: false, zip_title: false };
        let out = download_latest(&m, "https://flingtrainer.com/hk/", &d).unwrap();
        // 最大日期 v2 胜出；扩展名 ".2" 不是压缩包 → 按魔数追加 .zip
        assert_eq!(out.file_name, "Hollow.Knight.Trainer.v2.zip");
        assert!(out.out_path.exists());
        assert!(!d.join("Hollow.Knight.Trainer.v2").exists());
        assert_eq!(out.folder, d);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn download_latest_error_paths() {
        let d = std::env::temp_dir().join(format!("tm_dl_err_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // 空链接 → 先检查更新提示
        let m = DLMock { bytes: zip_like(), no_files: false, small: false, zip_title: false };
        let e = download_latest(&m, "", &d).unwrap_err();
        assert!(e.contains("还没有检查过更新"));
        // 页面无附件
        let m2 = DLMock { bytes: zip_like(), no_files: true, small: false, zip_title: false };
        let e2 = download_latest(&m2, "https://flingtrainer.com/hk/", &d).unwrap_err();
        assert!(e2.contains("没有解析到下载文件"));
        // 下载内容 <100 字节
        let m3 = DLMock { bytes: zip_like(), no_files: false, small: true, zip_title: false };
        let e3 = download_latest(&m3, "https://flingtrainer.com/hk/", &d).unwrap_err();
        assert!(e3.contains("下载失败"));
        assert!(std::fs::read_dir(&d).unwrap().next().is_none()); // 失败不留垃圾文件
        let _ = std::fs::remove_dir_all(&d);
    }

    /// FLiNG 信息对话框编排用 mock：搜索接口返回 SAMPLE，帖子页返回附件 HTML。
    struct PageMock {
        no_match: bool,
    }
    impl Fetcher for PageMock {
        fn get_text(&self, url: &str) -> Result<String, FetchError> {
            if url.contains("wp-json") {
                if self.no_match {
                    return Ok(r#"{"posts":[]}"#.to_string());
                }
                return Ok(SAMPLE.to_string());
            }
            Ok(r#"<a class="attachment-link" href="https://dl.example.com/t.zip" title="HK Trainer v3">updated 2026-07-01</a>"#.to_string())
        }
        fn get_bytes(&self, _url: &str) -> Result<Vec<u8>, FetchError> {
            Err(FetchError::Network("no".into()))
        }
    }

    #[test]
    fn load_page_search_mode() {
        let r = load_fling_page(&PageMock { no_match: false }, "Hollow Knight");
        assert_eq!(r.link, "https://flingtrainer.com/hk/");
        assert!(r.info.is_some());
        assert_eq!(r.files.len(), 1);
        assert_eq!(r.files[0].title, "HK Trainer v3");
    }

    #[test]
    fn load_page_url_mode_skips_search() {
        let r = load_fling_page(&PageMock { no_match: false }, "https://flingtrainer.com/hk/");
        assert_eq!(r.link, "https://flingtrainer.com/hk/");
        assert!(r.info.is_none(), "链接模式没有 FlingInfo");
        assert_eq!(r.files.len(), 1);
    }

    #[test]
    fn load_page_no_match() {
        let r = load_fling_page(&PageMock { no_match: true }, "Elden Ring");
        assert!(r.link.is_empty());
        assert!(r.files.is_empty());
    }

    /// download_file 用 mock：可注入超时/小文件/正常字节。
    struct Dl2Mock {
        fail: Option<FetchError>,
        small: bool,
    }
    impl Fetcher for Dl2Mock {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Ok(String::new())
        }
        fn get_bytes(&self, _url: &str) -> Result<Vec<u8>, FetchError> {
            Err(FetchError::Network("no".into()))
        }
        fn get_bytes_ref(&self, _url: &str, _referer: Option<&str>) -> Result<Vec<u8>, FetchError> {
            if let Some(e) = &self.fail {
                return Err(FetchError::Network(e.to_string()));
            }
            if self.small {
                return Ok(vec![0u8; 10]);
            }
            let mut v = vec![b'P', b'K'];
            v.extend(std::iter::repeat(b'x').take(200));
            Ok(v)
        }
    }

    #[test]
    fn download_file_error_and_success() {
        let d = std::env::temp_dir().join(format!("tm_df_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // 超时 → "下载超时"
        let e = download_file(&Dl2Mock { fail: Some(FetchError::Network("operation timed out".into())), small: false }, "https://x/t", None, &d, "Trainer").unwrap_err();
        assert_eq!(e, "下载超时");
        // <100 字节 → "下载的文件无效"，不留垃圾文件
        let e2 = download_file(&Dl2Mock { fail: None, small: true }, "https://x/t", None, &d, "Trainer").unwrap_err();
        assert_eq!(e2, "下载的文件无效");
        assert!(std::fs::read_dir(&d).unwrap().next().is_none());
        // 成功：标题非法字符被 sanitize，魔数补 .zip
        let out = download_file(&Dl2Mock { fail: None, small: false }, "https://x/t", None, &d, "HK Trainer v3: beta").unwrap();
        assert_eq!(out.file_name, "HK Trainer v3. beta.zip");
        assert!(out.out_path.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn download_latest_keeps_real_extension() {
        let d = std::env::temp_dir().join(format!("tm_dl_ext_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // 标题以 .zip 结尾 → 已是合法扩展名，不做魔数改名
        let m = DLMock { bytes: zip_like(), no_files: false, small: false, zip_title: true };
        let out = download_latest(&m, "https://flingtrainer.com/hk/", &d).unwrap();
        assert_eq!(out.file_name, "Hollow.Knight.Trainer.v2.zip");
        assert!(d.join("Hollow.Knight.Trainer.v2.zip.zip").exists() == false);
        let _ = std::fs::remove_dir_all(&d);
    }
}