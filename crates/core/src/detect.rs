//! 平台安装检测规则（C# `MatchNorm` 2460、`DetectPlatforms` 2651 的纯逻辑部分）。
//! 原始数据（注册表 appid、Epic manifests、GamePaths 目录）由 `tm-platform` 以
//! `ScanSnapshot` 注入；优先级 Steam → Epic → PC，与 C# 一致。
use crate::model::{Platform, ScanSnapshot};
use crate::naming::{norm_name, norm_set};
use std::collections::HashSet;
use std::path::Path;

/// C# `MatchNorm`：游戏名 / 中文名 / " - " 前后半段，任一归一化后命中集合即匹配。
pub fn match_norm(norm: &HashSet<String>, game: &str, cn: Option<&str>) -> bool {
    let candidates: [Option<&str>; 2] = [Some(game), cn];
    for c in candidates.into_iter().flatten() {
        if norm.contains(&norm_name(c)) {
            return true;
        }
        if let Some(dash) = c.rfind(" - ") {
            if dash > 0 {
                if norm.contains(&norm_name(&c[..dash])) {
                    return true;
                }
                if norm.contains(&norm_name(&c[dash + 3..])) {
                    return true;
                }
            }
        }
    }
    false
}

/// 游戏 → 平台。`steam_id` 为游戏名→appid 缓存结果（"-" 表示查过未找到）。
pub fn detect(
    game: &str,
    cn: Option<&str>,
    steam_id: Option<&str>,
    snap: &ScanSnapshot,
) -> Option<Platform> {
    if let Some(id) = steam_id {
        if id != "-" && snap.steam_installed_ids.contains(id) {
            return Some(Platform::Steam);
        }
    }
    let epic_norm = norm_set(&snap.epic_names);
    if match_norm(&epic_norm, game, cn) {
        return Some(Platform::Epic);
    }
    let dir_names: Vec<String> = snap
        .custom_dirs
        .iter()
        .filter_map(|d| d.file_name().map(|f| f.to_string_lossy().to_string()))
        .collect();
    let pc_norm = norm_set(&dir_names);
    if match_norm(&pc_norm, game, cn) {
        return Some(Platform::Pc);
    }
    None
}

/// 读取 GamePaths.txt 的纯逻辑部分（C# `LoadExtraGamePaths` 2434：过滤注释与不存在目录）。
pub fn parse_game_paths(text: &str, exists: impl Fn(&Path) -> bool) -> Vec<String> {
    let mut list = Vec::new();
    let text = crate::naming::strip_bom(text);
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if exists(Path::new(t)) {
            list.push(t.to_string());
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn snap() -> ScanSnapshot {
        let mut s = ScanSnapshot::default();
        s.steam_installed_ids = ["236850".to_string()].into_iter().collect();
        s.epic_names = vec!["Silksong".to_string(), "Hollow Knight".to_string()];
        s.custom_dirs = vec![PathBuf::from("E:/games/Warm Snow")];
        s
    }

    #[test]
    fn steam_by_appid() {
        assert_eq!(detect("Hollow Knight", None, Some("236850"), &snap()), Some(Platform::Steam));
        // "-" 负缓存不算 Steam 命中，但名字仍可能命中 Epic
        assert_eq!(
            detect("Hollow Knight", None, Some("-"), &snap()),
            Some(Platform::Epic)
        );
    }

    #[test]
    fn epic_by_name_norm() {
        assert_eq!(
            detect("Hollow Knight", None, None, &snap()),
            Some(Platform::Epic)
        );
    }

    #[test]
    fn match_norm_dash_split() {
        let set: HashSet<String> = ["silksong".to_string()].into_iter().collect();
        assert!(match_norm(&set, "Hollow Knight - Silksong", None));
        assert!(!match_norm(&set, "Hollow Knight", None));
    }

    #[test]
    fn pc_custom_dir() {
        assert_eq!(detect("Warm Snow", None, None, &snap()), Some(Platform::Pc));
    }

    #[test]
    fn game_paths_skips_comments_and_missing() {
        let got = parse_game_paths("# comment\nD:\\games\\a\n\nrelative\n", |p| p.to_str() == Some("D:\\games\\a"));
        assert_eq!(got, vec!["D:\\games\\a"]);
    }
}