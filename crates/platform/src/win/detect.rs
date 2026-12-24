//! 平台检测的原始读取层（契约 §2：规则在 core::detect，原始 IO 在这里）。
//! - Steam：HKCU\Software\Valve\Steam\SteamPath 定位根目录 → 扫描各库 appmanifest_*.acf
//!   （对应 C# `SteamInstalledAppIds` 2478，含 libraryfolders.vdf 多库）。
//! - Epic：CommonApplicationData 启动器 Manifests\*.item 的 DisplayName/AppName
//!   + eglv2 import-scan 与 installations.jsonl（对应 C# `EpicInstalledNames` 2528）。
//! 解析函数为纯逻辑，可单测；IO 函数仅在本机可用。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use windows::core::HSTRING;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::*;

// ---------- 纯解析（单测） ----------

/// libraryfolders.vdf：提取所有 `"path"` 的值并还原 `\\` → `\`。
/// 兼容 `"path" "..."` 与 `"path" : "..."` 两种写法。
pub fn parse_library_paths(vdf: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = vdf.as_bytes();
    let mut i = 0;
    while let Some(rel) = vdf[i..].find("\"path\"") {
        let mut j = i + rel + "\"path\"".len();
        while j < bytes.len() && (bytes[j] as char).is_ascii_whitespace() {
            j += 1;
        }
        if j < bytes.len() && bytes[j] == b':' {
            j += 1;
            while j < bytes.len() && (bytes[j] as char).is_ascii_whitespace() {
                j += 1;
            }
        }
        if j < bytes.len() && bytes[j] == b'"' {
            j += 1;
            let start = j;
            while j < bytes.len() && bytes[j] != b'"' {
                j += 1;
            }
            out.push(vdf[start..j].replace("\\\\", "\\"));
        }
        i += rel + "\"path\"".len();
    }
    out
}

/// appmanifest_XXXX.acf 文件名 → appid（非该模式返回 None）。
pub fn appid_from_manifest(basename_no_ext: &str) -> Option<String> {
    const P: &str = "appmanifest_";
    if basename_no_ext.len() > P.len() && basename_no_ext.starts_with(P) {
        Some(basename_no_ext[P.len()..].to_string())
    } else {
        None
    }
}

/// 从 JSON 文本提取 `"Key":"value"` 的原始值（保留转义，与 C# 正则组语义一致）。
/// 跳过 `\"` 转义；找不到返回 None。
pub fn json_str_value(json: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let bytes = json.as_bytes();
    let mut i = 0;
    while let Some(rel) = json[i..].find(&pat) {
        let mut j = i + rel + pat.len();
        while j < bytes.len() && (bytes[j] as char).is_ascii_whitespace() {
            j += 1;
        }
        if j < bytes.len() && bytes[j] == b':' {
            j += 1;
            while j < bytes.len() && (bytes[j] as char).is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                j += 1;
                let mut raw = String::new();
                while j < bytes.len() {
                    if bytes[j] == b'\\' && j + 1 < bytes.len() {
                        raw.push(bytes[j] as char);
                        raw.push(bytes[j + 1] as char);
                        j += 2;
                    } else if bytes[j] == b'"' {
                        break;
                    } else {
                        raw.push(bytes[j] as char);
                        j += 1;
                    }
                }
                return Some(raw);
            }
        }
        i += rel + 1;
    }
    None
}

/// installations.jsonl 单行：提取 `"dir"` 并取目录 basename（C# 2577-2583）。
pub fn epic_dir_basename(line: &str) -> Option<String> {
    let d = json_str_value(line, "dir")?;
    let d = d.replace("\\\\", "\\");
    let trimmed = d.trim_end_matches('\\');
    Path::new(trimmed)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
}

/// Epic .item 清单 → 加入的名称集合（DisplayName + AppName）。
pub fn epic_names_from_item(json: &str) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["DisplayName", "AppName"] {
        if let Some(v) = json_str_value(json, key) {
            out.push(v);
        }
    }
    out
}

// ---------- FindGameDir 纯解析（C# 2776-2938，单测） ----------

/// 字节级 ASCII 不区分大小写子串查找（避免 to_lowercase 改变偏移）。
fn find_ic(hay: &[u8], pat: &[u8], from: usize) -> Option<usize> {
    if pat.is_empty() || hay.len() < from + pat.len() {
        return None;
    }
    (from..=hay.len() - pat.len()).find(|&i| hay[i..i + pat.len()].eq_ignore_ascii_case(pat))
}

/// ACF（VDF）取值：`"key"<空白>"value"`，键大小写不敏感（C# 2812/2823 正则等价）。
/// 值保留反斜杠转义对（`\\`、`\"` 原样两字符），与 C# Regex 组一致；调用方自行还原。
/// 键后不是空白+引号时继续找下一处（正则整体匹配语义）。
pub fn acf_str_value(text: &str, key: &str) -> Option<String> {
    let key_q = format!("\"{key}\"");
    let pat = key_q.as_bytes();
    let bytes = text.as_bytes();
    let mut i = 0;
    while let Some(rel) = find_ic(&bytes[i..], pat, 0) {
        let mut j = i + rel + pat.len();
        while j < bytes.len() && (bytes[j] as char).is_ascii_whitespace() {
            j += 1;
        }
        if j < bytes.len() && bytes[j] == b'"' {
            j += 1;
            let mut raw = String::new();
            while j < bytes.len() {
                if bytes[j] == b'\\' && j + 1 < bytes.len() {
                    raw.push(bytes[j] as char);
                    raw.push(bytes[j + 1] as char);
                    j += 2;
                } else if bytes[j] == b'"' {
                    break;
                } else {
                    raw.push(bytes[j] as char);
                    j += 1;
                }
            }
            return Some(raw);
        }
        i += rel + 1;
    }
    None
}

/// InstalDir 原始值还原：`\\`→`\`；含 `\root\`（不区分大小写）且后面有内容时截取其后（C# 2815-2817）。
pub fn acf_installdir(raw: &str) -> String {
    let inst = raw.replace("\\\\", "\\");
    let b = inst.as_bytes();
    if let Some(pos) = find_ic(b, b"\\root\\", 0) {
        if pos + 6 < inst.len() {
            return inst[pos + 6..].to_string();
        }
    }
    inst
}

/// Epic 安装位置尾部 `.egstore` 截断（C# 2864-2865：es>0 且到末尾才截）。
pub fn strip_egstore(loc: &str) -> String {
    let b = loc.as_bytes();
    let mut last: Option<usize> = None;
    let mut i = 0;
    while let Some(rel) = find_ic(&b[i..], b".egstore", 0) {
        last = Some(i + rel);
        i += rel + 1;
    }
    match last {
        Some(es) if es > 0 && es + 8 >= loc.len() => loc[..es].to_string(),
        _ => loc.to_string(),
    }
}

/// `[\._\-\s]+v\d[\w.\-]*$` 去版本号后缀（C# 2920 正则；\w 为 Unicode 词字符）。
pub fn trim_version_suffix(dn: &str) -> String {
    fn match_at(s: &[char]) -> bool {
        let mut i = 0;
        while i < s.len() && (s[i] == '.' || s[i] == '_' || s[i] == '-' || s[i].is_whitespace()) {
            i += 1;
        }
        if i == 0 || i >= s.len() {
            return false;
        }
        if s[i] != 'v' && s[i] != 'V' {
            return false;
        }
        i += 1;
        if i >= s.len() || !s[i].is_ascii_digit() {
            return false;
        }
        i += 1;
        while i < s.len() {
            let c = s[i];
            if !(c.is_alphanumeric() || c == '.' || c == '-' || c == '_') {
                return false;
            }
            i += 1;
        }
        true
    }
    let chars: Vec<char> = dn.chars().collect();
    for start in 0..chars.len() {
        if match_at(&chars[start..]) {
            return chars[..start].iter().collect();
        }
    }
    dn.to_string()
}

/// 名称命中判定（C# 2871/2881/2900/2917/2931）：归一化名相等，或（dash=true 且含 " - "）取前缀再比。
pub fn name_hit(name: &str, target: &str, cn_target: Option<&str>, dash: bool) -> bool {
    use tm_core::naming::norm_name;
    let n = norm_name(name);
    if n == target {
        return true;
    }
    if let Some(c) = cn_target {
        if n == c {
            return true;
        }
    }
    if dash {
        if let Some(d) = name.rfind(" - ") {
            if d > 0 {
                let p = norm_name(&name[..d]);
                if p == target {
                    return true;
                }
                if let Some(c) = cn_target {
                    if p == c {
                        return true;
                    }
                }
            }
        }
    }
    false
}

// ---------- Win32 IO（仅本机） ----------

fn reg_query_string(root: HKEY, sub: &str, value: &str) -> Option<String> {
    unsafe {
        let s = HSTRING::from(sub);
        let v = HSTRING::from(value);
        let mut hkey = HKEY::default();
        let rc = RegOpenKeyExW(root, &s, 0, KEY_READ, &mut hkey);
        if rc != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u16; 520];
        let mut len = (buf.len() * 2) as u32;
        let rc = RegQueryValueExW(hkey, &v, None, None, Some(buf.as_mut_ptr() as *mut u8), Some(&mut len));
        let _ = RegCloseKey(hkey);
        if rc != ERROR_SUCCESS {
            return None;
        }
        let n = (len as usize / 2).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0').to_string())
    }
}

/// 读 REG_DWORD（AppsUseLightTheme 等）。
fn reg_query_dword(root: HKEY, sub: &str, value: &str) -> Option<u32> {
    unsafe {
        let s = HSTRING::from(sub);
        let v = HSTRING::from(value);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(root, &s, 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
            return None;
        }
        let mut data = 0u32;
        let mut len = 4u32;
        let rc = RegQueryValueExW(
            hkey,
            &v,
            None,
            None,
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut len),
        );
        let _ = RegCloseKey(hkey);
        if rc != ERROR_SUCCESS {
            return None;
        }
        Some(data)
    }
}

/// 系统级暗色模式：HKCU Themes\Personalize 的 `AppsUseLightTheme` == 0 即暗色。
/// 读不到（老系统/无此项）按亮色处理，与 C# 默认行为一致。
pub fn system_dark_mode() -> bool {
    reg_query_dword(
        HKEY_CURRENT_USER,
        "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        "AppsUseLightTheme",
    )
    .map(|v| v == 0)
    .unwrap_or(false)
}

/// Steam 根目录：注册表 SteamPath → 回退 Program Files (x86)\Steam（C# 2490-2495）。
pub fn steam_root() -> Option<PathBuf> {
    if let Some(p) = reg_query_string(HKEY_CURRENT_USER, "Software\\Valve\\Steam", "SteamPath") {
        let pb = PathBuf::from(p);
        if pb.join("steamapps").is_dir() {
            return Some(pb);
        }
    }
    let pf = std::env::var("ProgramFiles(x86)").ok()?;
    let alt = PathBuf::from(pf).join("Steam");
    if alt.join("steamapps").is_dir() {
        Some(alt)
    } else {
        None
    }
}

/// 已安装 Steam appid 集合（C# `SteamInstalledAppIds`）。
pub fn steam_installed_appids() -> HashSet<String> {
    let mut ids = HashSet::new();
    let Some(root) = steam_root() else { return ids };
    let mut libs = vec![root.join("steamapps")];
    let vdf = root.join("steamapps").join("libraryfolders.vdf");
    if let Ok(txt) = fs::read_to_string(&vdf) {
        for p in parse_library_paths(&txt) {
            libs.push(PathBuf::from(p).join("steamapps"));
        }
    }
    for dir in libs {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("appmanifest_") && name.ends_with(".acf") {
                let stem = name.trim_end_matches(".acf");
                if let Some(id) = appid_from_manifest(stem) {
                    ids.insert(id);
                }
            }
        }
    }
    ids
}

/// 已安装 Epic 游戏名称集合（C# `EpicInstalledNames`）。
pub fn epic_installed_names() -> HashSet<String> {
    let mut names = HashSet::new();
    // 旧版启动器 Manifests
    if let Ok(pd) = std::env::var("ProgramData") {
        let dir = Path::new(&pd)
            .join("Epic")
            .join("EpicGamesLauncher")
            .join("Data")
            .join("Manifests");
        if dir.is_dir() {
            if let Ok(files) = fs::read_dir(&dir) {
                for e in files.flatten() {
                    let p = e.path();
                    if p.extension().map(|x| x == "item").unwrap_or(false) {
                        if let Ok(json) = fs::read_to_string(&p) {
                            names.extend(epic_names_from_item(&json));
                        }
                    }
                }
            }
        }
    }
    // 新版 eglv2
    if let Ok(la) = std::env::var("LOCALAPPDATA") {
        let v2 = Path::new(&la).join("com.epicgames.eglv2");
        let scan = v2.join("import-scan").join("v1-items");
        if scan.is_dir() {
            if let Ok(files) = fs::read_dir(&scan) {
                for e in files.flatten() {
                    let p = e.path();
                    if p.extension().map(|x| x == "item").unwrap_or(false) {
                        if let Ok(json) = fs::read_to_string(&p) {
                            if let Some(v) = json_str_value(&json, "DisplayName") {
                                names.insert(v);
                            }
                        }
                    }
                }
            }
        }
        let jsonl = v2.join("installations.jsonl");
        if let Ok(content) = fs::read_to_string(&jsonl) {
            for line in content.lines() {
                if let Some(b) = epic_dir_basename(line) {
                    names.insert(b);
                }
            }
        }
    }
    names
}

/// 定位游戏安装目录（C# `FindGameDir` 2776-2938 移植）。
/// 顺序：Steam（appid 缓存 → appmanifest InstalDir/name）→ Epic（.item 清单 +
/// installations.jsonl）→ 自定义目录（一级子目录 + 去版本号后缀 + "Epic Games" 子目录）。
/// 任何一步 IO 失败静默跳过（与 C# try/catch 一致）。
///
/// - `cn`：该游戏的中文名（无则 None）。
/// - `steam_id`：`_steam_apps.txt` 缓存里的 appid（"-" / 空 = 未查到，跳过 Steam）。
/// - `extra_roots`：GamePaths.txt 登记的自定义安装根目录。
pub fn find_game_dir(game: &str, cn: Option<&str>, steam_id: Option<&str>, extra_roots: &[PathBuf]) -> Option<PathBuf> {
    use tm_core::naming::norm_name;
    let target = norm_name(game);
    let cn_target: Option<String> = cn
        .filter(|c| !c.is_empty() && *c != game)
        .map(|c| norm_name(c));
    let cn_ref = cn_target.as_deref();

    // ---- Steam ----
    if let Some(id) = steam_id {
        if !id.is_empty() && id != "-" {
            if let Some(root) = steam_root() {
                let mut libs = vec![root.join("steamapps")];
                let vdf = root.join("steamapps").join("libraryfolders.vdf");
                if let Ok(txt) = fs::read_to_string(&vdf) {
                    for p in parse_library_paths(&txt) {
                        libs.push(PathBuf::from(p).join("steamapps"));
                    }
                }
                for sa in &libs {
                    let acf = sa.join(format!("appmanifest_{id}.acf"));
                    let Ok(text) = fs::read_to_string(&acf) else { continue };
                    // C# 偏差#3：C# 2812 正则误拼 "InstalDir"（9 字符，单 l），与 ACF 真实键
                    // "installdir"（10 字符）永不匹配 → 该分支在 v5.33 是死代码。此处用真实键修复。
                    if let Some(raw) = acf_str_value(&text, "installdir") {
                        let inst = acf_installdir(&raw);
                        // 多数 installdir 是相对目录名 → 拼该库 common 下；绝对路径直接用
                        let cand = if !inst.contains(':') && !inst.contains('\\') {
                            sa.join("common").join(&inst)
                        } else {
                            PathBuf::from(&inst)
                        };
                        if cand.is_dir() {
                            return Some(cand);
                        }
                    }
                    if let Some(nm) = acf_str_value(&text, "name") {
                        let common = sa.join("common").join(&nm);
                        if common.is_dir() {
                            return Some(common);
                        }
                        // 实际目录名可能与清单名不一致：遍历 common 按归一化名匹配
                        if let Ok(entries) = fs::read_dir(sa.join("common")) {
                            let want = norm_name(&nm);
                            for e in entries.flatten() {
                                let p = e.path();
                                if p.is_dir() {
                                    if let Some(fn_) = p.file_name() {
                                        if norm_name(&fn_.to_string_lossy()) == want {
                                            return Some(p);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // ---- Epic ----
    let mut item_files: Vec<PathBuf> = Vec::new();
    let v2 = std::env::var("LOCALAPPDATA")
        .map(|la| Path::new(&la).join("com.epicgames.eglv2"))
        .ok();
    if let Some(v2) = &v2 {
        let scan = v2.join("import-scan").join("v1-items");
        if scan.is_dir() {
            if let Ok(files) = fs::read_dir(&scan) {
                for e in files.flatten() {
                    if e.path().extension().map(|x| x == "item").unwrap_or(false) {
                        item_files.push(e.path());
                    }
                }
            }
        }
    }
    if let Ok(pd) = std::env::var("ProgramData") {
        let old = Path::new(&pd)
            .join("Epic")
            .join("EpicGamesLauncher")
            .join("Data")
            .join("Manifests");
        if old.is_dir() {
            if let Ok(files) = fs::read_dir(&old) {
                for e in files.flatten() {
                    if e.path().extension().map(|x| x == "item").unwrap_or(false) {
                        item_files.push(e.path());
                    }
                }
            }
        }
    }
    for f in &item_files {
        let Ok(json) = fs::read_to_string(f) else { continue };
        let loc_raw = match json_str_value(&json, "ManifestLocation") {
            Some(v) => v,
            None => match json_str_value(&json, "InstallLocation") {
                Some(v) => v,
                None => continue,
            },
        };
        let loc = loc_raw.replace("\\\\", "\\");
        let dir = strip_egstore(&loc);
        if dir.is_empty() || !Path::new(&dir).is_dir() {
            continue;
        }
        // DisplayName 命中（含 " - " 前缀）或目录名命中
        let mut hit = false;
        if let Some(dn) = json_str_value(&json, "DisplayName") {
            hit = name_hit(&dn, &target, cn_ref, true);
        }
        if !hit {
            if let Some(bn) = Path::new(&dir).file_name() {
                hit = name_hit(&bn.to_string_lossy(), &target, cn_ref, false);
            }
        }
        if hit {
            return Some(PathBuf::from(dir));
        }
    }
    if let Some(v2) = &v2 {
        let jsonl = v2.join("installations.jsonl");
        if let Ok(content) = fs::read_to_string(&jsonl) {
            for line in content.lines() {
                let Some(raw) = json_str_value(line, "dir") else { continue };
                let d = raw.replace("\\\\", "\\");
                if d.is_empty() || !Path::new(&d).is_dir() {
                    continue;
                }
                if let Some(bn) = Path::new(&d).file_name() {
                    if name_hit(&bn.to_string_lossy(), &target, cn_ref, false) {
                        return Some(PathBuf::from(d));
                    }
                }
            }
        }
    }

    // ---- 自定义安装路径 ----
    for root in extra_roots {
        if !root.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(root) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let dn = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if name_hit(&dn, &target, cn_ref, false) {
                return Some(p);
            }
            let trimmed = trim_version_suffix(&dn);
            if name_hit(&trimmed, &target, cn_ref, false) {
                return Some(p);
            }
        }
        let epic_sub = root.join("Epic Games");
        if epic_sub.is_dir() {
            if let Ok(entries) = fs::read_dir(&epic_sub) {
                for e in entries.flatten() {
                    let p = e.path();
                    if !p.is_dir() {
                        continue;
                    }
                    if let Some(fn_) = p.file_name() {
                        if name_hit(&fn_.to_string_lossy(), &target, cn_ref, false) {
                            return Some(p);
                        }
                    }
                }
            }
        }
    }
    None
}

/// C# `DetectPlatforms` 2748：登记根目录下的一级子目录名集合
/// （第三方游戏按"根目录下的游戏文件夹名"匹配打 PC 标记）。
/// 只读一层，不递归；读不了的根目录静默跳过（与 C# try/catch 一致）。
pub fn custom_root_dirs(roots: &[PathBuf]) -> Vec<String> {
    let mut out = Vec::new();
    for root in roots {
        if let Ok(entries) = fs::read_dir(root) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if let Some(n) = p.file_name() {
                        out.push(n.to_string_lossy().into_owned());
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_library_paths_basic() {
        let vdf = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\" : \"D:\\\\SteamLibrary\"\n\t}\n}";
        let p = parse_library_paths(vdf);
        assert_eq!(p, vec!["C:\\Program Files (x86)\\Steam".to_string(), "D:\\SteamLibrary".to_string()]);
    }

    #[test]
    fn parse_library_paths_none() {
        assert!(parse_library_paths("no paths here").is_empty());
    }

    #[test]
    fn appid_from_manifest_names() {
        assert_eq!(appid_from_manifest("appmanifest_440").as_deref(), Some("440"));
        assert_eq!(appid_from_manifest("appmanifest_"), None);
        assert_eq!(appid_from_manifest("sharedconfig"), None);
    }

    #[test]
    fn json_str_value_escapes_and_missing() {
        let j = r#"{"DisplayName":"Hollow \"Knight\"","AppName":"hk"}"#;
        assert_eq!(json_str_value(j, "DisplayName").as_deref(), Some("Hollow \\\"Knight\\\""));
        assert_eq!(json_str_value(j, "AppName").as_deref(), Some("hk"));
        assert_eq!(json_str_value(j, "Missing"), None);
        // 键必须带引号完整匹配，不能误中子串
        assert_eq!(json_str_value(r#"{"MyDisplayName":"x"}"#, "DisplayName"), None);
    }

    #[test]
    fn test_epic_dir_basename() {
        let line = r#"{"dir":"D:\\Games\\Hollow Knight","other":1}"#;
        assert_eq!(epic_dir_basename(line).as_deref(), Some("Hollow Knight"));
        // 真实 jsonl 里尾部路径分隔符也是 JSON 转义的双反斜杠
        assert_eq!(
            epic_dir_basename(r#"{"dir":"D:\\Games\\Trailing\\"}"#).as_deref(),
            Some("Trailing")
        );
    }

    #[test]
    fn epic_names_from_item_both_keys() {
        let v = epic_names_from_item(r#"{"DisplayName":"Control","AppName":"control"}"#);
        assert_eq!(v, vec!["Control".to_string(), "control".to_string()]);
    }

    #[test]
    fn acf_str_value_basic_and_ic() {
        // C# ACF：键后跟 tab/空白+引号，键大小写不敏感
        let acf = "\"AppState\"\n{\n\t\t\"appid\"\t\t\"440\"\n\t\t\"name\"\t\t\"Team Fortress 2\"\n\t\t\"installdir\"\t\t\"Team Fortress 2\"\n}";
        assert_eq!(acf_str_value(acf, "name").as_deref(), Some("Team Fortress 2"));
        assert_eq!(acf_str_value(acf, "installdir").as_deref(), Some("Team Fortress 2"));
        assert_eq!(acf_str_value(acf, "InstallDir").as_deref(), Some("Team Fortress 2"));
        // 键后不是引号 → 跳过找下一处
        let t = "\"name\" 123\n\"name\"\t\t\"real\"";
        assert_eq!(acf_str_value(t, "name").as_deref(), Some("real"));
        assert_eq!(acf_str_value(t, "missing"), None);
    }

    #[test]
    fn acf_str_value_keeps_escapes() {
        // 值内 `\\`（JSON/ACF 双反斜杠）原样保留，由调用方还原
        let t = "\"InstalDir\"\t\t\"D:\\\\Steamapps\\\\common\\\\Game\"";
        assert_eq!(acf_str_value(t, "InstalDir").as_deref(), Some("D:\\\\Steamapps\\\\common\\\\Game"));
    }

    #[test]
    fn acf_installdir_unescape_and_root() {
        // 相对名原样
        assert_eq!(acf_installdir("BlackMythWukong"), "BlackMythWukong");
        // 双反斜杠还原
        assert_eq!(acf_installdir("D:\\\\Steam\\\\Game"), "D:\\Steam\\Game");
        // \root\ 截取（C# 2816-2817）：跳过 \root\ 6 字符，剩 "Steam\Game"
        assert_eq!(acf_installdir("\\root\\Steam\\Game"), "Steam\\Game");
        // 含 \root\ 但在末尾（root+6 == len）→ 不截
        assert_eq!(acf_installdir("x\\root\\"), "x\\root\\");
        // 大小写不敏感
        assert_eq!(acf_installdir("a\\ROOT\\b"), "b");
    }

    #[test]
    fn strip_egstore_tail_only() {
        // C# Substring(0, es) 保留尾部分隔符（Directory.Exists 不受影响）
        assert_eq!(strip_egstore("D:\\Games\\Hollow.knight\\.egstore"), "D:\\Games\\Hollow.knight\\");
        // .egstore 不在末尾 → 不截
        assert_eq!(strip_egstore("D:\\Games\\.egstore\\Hollow"), "D:\\Games\\.egstore\\Hollow");
        // 大小写不敏感
        assert_eq!(strip_egstore("D:\\Games\\X.EGSTORE"), "D:\\Games\\X");
    }

    #[test]
    fn trim_version_suffix_basic() {
        assert_eq!(trim_version_suffix("Hollow Knight v1.5.2"), "Hollow Knight");
        assert_eq!(trim_version_suffix("Game_V2.0"), "Game");
        assert_eq!(trim_version_suffix("game v1"), "game");
        // 无版本号 → 原样
        assert_eq!(trim_version_suffix("Hollow Knight"), "Hollow Knight");
        // 无 v 前缀不匹配（正则要求 v+数字）
        assert_eq!(trim_version_suffix("game-1"), "game-1");
        // v 后必须跟数字
        assert_eq!(trim_version_suffix("Game vNext"), "Game vNext");
        // 版本段后有空格（不在 [\w.-]）→ 匹配最左侧可行起点
        assert_eq!(trim_version_suffix("Game v1.0 v2"), "Game v1.0");
        // 匹配须有分隔符前缀且延伸到串尾：\w 含 CJK，但缺分隔符/中间有空格都不匹配
        assert_eq!(trim_version_suffix("游戏 v1中文"), "游戏");
        assert_eq!(trim_version_suffix("游戏v1"), "游戏v1");
        assert_eq!(trim_version_suffix("游戏 v1 中文"), "游戏 v1 中文");
    }

    #[test]
    fn name_hit_rules() {
        use tm_core::naming::norm_name;
        let t = norm_name("Hollow Knight");
        assert!(name_hit("Hollow Knight", &t, None, false));
        assert!(name_hit("HOLLOW-knight", &t, None, false));
        assert!(!name_hit("Hollow Knight Silksong", &t, None, false));
        // dash 前缀匹配（仅 dash=true 时）
        assert!(name_hit("Hollow Knight - v1.5", &t, None, true));
        assert!(!name_hit("Hollow Knight - v1.5", &t, None, false));
        // 中文名
        let c = norm_name("空洞骑士");
        assert!(name_hit("空洞骑士", &t, Some(&c), false));
    }
}