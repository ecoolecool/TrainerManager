//! 修改器目录扫描与分组（C# `Scan` 1407 / `IsTrainerFile` 1438 / `AddEntry` 1446）。
//! 规则：子目录名（CleanGameName 后）为游戏组；根目录散文件归 `(未整理)`；
//! `_` 开头目录/文件跳过；只收 .exe/.rar/.zip/.7z 且名字不以 TrainerManager 开头。
use std::collections::BTreeMap;
use std::path::Path;

use chrono::{DateTime, NaiveDateTime};

use tm_core::model::{TrainerEntry, UNSORTED};
use tm_core::naming::clean_game_name;

/// 游戏行：英文名（清洗后）+ 该组全部修改器文件。
#[derive(Debug, Clone)]
pub struct GameRow {
    pub game: String,
    pub entries: Vec<TrainerEntry>,
}

impl GameRow {
    pub fn total_size(&self) -> u64 {
        self.entries.iter().map(|e| e.size).sum()
    }
}

pub fn is_trainer_file(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if name.starts_with("trainermanager") {
        return false;
    }
    matches!(
        path.extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .as_deref(),
        Some("exe") | Some("rar") | Some("zip") | Some("7z")
    )
}

/// 文件修改时间 → 本地 NaiveDateTime（C# FileInfo.LastWriteTime）。
fn modified_of(path: &Path) -> NaiveDateTime {
    std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .map(|t| DateTime::<chrono::Local>::from(t).naive_local())
        .unwrap_or_else(|| chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap())
}

fn entry_of(path: &std::path::PathBuf, game: &str) -> Option<TrainerEntry> {
    if !is_trainer_file(path) {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    Some(TrainerEntry {
        game: game.to_string(),
        name: path.file_name()?.to_string_lossy().to_string(),
        path: path.clone(),
        size: meta.len(),
        modified: modified_of(path),
    })
}

/// 扫描目录 → 按游戏分组的有序表（与 C# 一致：目录组在前、未整理在后由 BTreeMap 排序决定）。
pub fn scan(dir: &Path) -> Vec<GameRow> {
    let mut map: BTreeMap<String, Vec<TrainerEntry>> = BTreeMap::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            dirs.push(p);
        } else {
            files.push(p);
        }
    }
    dirs.sort();
    files.sort();

    for d in dirs {
        let Some(dn) = d.file_name().map(|n| n.to_string_lossy().to_string()) else { continue };
        if dn.starts_with('_') {
            continue;
        }
        let game = clean_game_name(&dn);
        if game.is_empty() {
            continue;
        }
        let Ok(rd2) = std::fs::read_dir(&d) else { continue };
        let mut inner: Vec<_> = rd2.flatten().map(|e| e.path()).collect();
        inner.sort();
        for f in inner {
            if let Some(en) = entry_of(&f, &game) {
                map.entry(game.clone()).or_default().push(en);
            }
        }
    }
    for f in files {
        let Some(fn_) = f.file_name().map(|n| n.to_string_lossy().to_string()) else { continue };
        if fn_.starts_with('_') {
            continue;
        }
        if let Some(en) = entry_of(&f, UNSORTED) {
            map.entry(UNSORTED.to_string()).or_default().push(en);
        }
    }

    map.into_iter()
        .map(|(game, entries)| GameRow { game, entries })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trainer_file_rules() {
        assert!(is_trainer_file(Path::new("a/b/Hollow Knight Trainer.exe")));
        assert!(is_trainer_file(Path::new("a/b/x.zip")));
        assert!(!is_trainer_file(Path::new("a/b/TrainerManager.exe")));
        assert!(!is_trainer_file(Path::new("a/b/readme.txt")));
        assert!(!is_trainer_file(Path::new("a/b/noext")));
    }

    #[test]
    fn scan_groups_and_skips() {
        let d = std::env::temp_dir().join(format!("tm_lib_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Hollow Knight")).unwrap();
        std::fs::create_dir_all(d.join("_cache")).unwrap();
        std::fs::write(d.join("Hollow Knight").join("HK Trainer.exe"), b"x").unwrap();
        std::fs::write(d.join("Hollow Knight").join("notes.txt"), b"x").unwrap();
        std::fs::write(d.join("_cache").join("z.exe"), b"x").unwrap();
        std::fs::write(d.join("loose.zip"), b"x").unwrap();
        std::fs::write(d.join("_recent_marks.txt"), b"x").unwrap();

        let rows = scan(&d);
        let games: Vec<&str> = rows.iter().map(|r| r.game.as_str()).collect();
        assert_eq!(games, vec!["(未整理)", "Hollow Knight"]);
        let hk = rows.iter().find(|r| r.game == "Hollow Knight").unwrap();
        assert_eq!(hk.entries.len(), 1);
        let loose = rows.iter().find(|r| r.game == UNSORTED).unwrap();
        assert_eq!(loose.entries.len(), 1);
        assert_eq!(loose.entries[0].name, "loose.zip");
        let _ = std::fs::remove_dir_all(&d);
    }
}