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
}