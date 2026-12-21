//! 旧配置一键迁移（契约 §2 表 15：`app::migration` 一次性完成，旧文件只读保留）。
//! 覆盖 C# v5.33 便携布局的两处散落持久化：
//! - `TrainerManager.ini`（`Root=` 修改器目录、`Theme=` 主题，C# LoadDir 1287 / LoadThemeMode 1331）
//! - `GameNames.txt`（中英映射，C# LoadGameNames 416）
//! 幂等：只补配置里缺失的项，绝不覆盖已有配置；旧文件不删不改。
//! 其余旧文件（_fling_updates.txt / _recent_marks.txt / _steam_apps.txt / 封面）
//! 本就是同一文本格式，程序直接原地读写，无需迁移。
use std::path::Path;

use tm_core::config::{Config, Theme};
use tm_core::game_names::parse_game_names_txt;
use tm_core::portable::Portable;

use crate::automation::dir_ref;

/// 迁移结果摘要（供日志/测试断言）。
#[derive(Debug, Default, PartialEq)]
pub struct MigrationReport {
    /// 是否从 ini 采纳了修改器目录
    pub dir_from_ini: bool,
    /// 修改器目录是否来自 C# LoadDir 的 D:\Trainer 兜底
    pub dir_from_fallback: bool,
    /// 是否从 ini 采纳了主题
    pub theme_from_ini: bool,
    /// 从 GameNames.txt 补入的映射条数
    pub game_names_added: usize,
}

/// 解析 ini 的 `Root=` 行（大小写不敏感，C# LoadDir 1287 语义：目录必须存在才采纳）。
fn parse_ini_root(text: &str) -> Option<String> {
    for line in text.lines() {
        let t = line.trim_start();
        if t.len() > 5 && t[..5].eq_ignore_ascii_case("Root=") {
            let p = t[5..].trim();
            if !p.is_empty() && Path::new(p).is_dir() {
                return Some(p.to_string());
            }
        }
    }
    None
}

/// 解析 ini 的 `Theme=` 行（C# LoadThemeMode 1331：仅认 dark/light/auto，auto=跟随系统）。
fn parse_ini_theme(text: &str) -> Option<Theme> {
    for line in text.lines() {
        let t = line.trim_start();
        if t.len() > 6 && t[..6].eq_ignore_ascii_case("Theme=") {
            let v = t[6..].trim().to_ascii_lowercase();
            return match v.as_str() {
                "dark" => Some(Theme::Dark),
                "light" => Some(Theme::Light),
                "auto" => Some(Theme::System),
                _ => None,
            };
        }
    }
    None
}

/// 就地迁移旧配置。返回 true 表示 cfg 有变化（调用方应保存）。
/// 旧文件只读；不存在的旧文件直接跳过。
pub fn migrate_legacy(portable: &Portable, cfg: &mut Config) -> MigrationReport {
    let mut report = MigrationReport::default();

    // ---- TrainerManager.ini ----
    let ini_path = portable.root.join("TrainerManager.ini");
    // C# SaveIni 带 BOM 写出；read_to_string 不剥，首行 `Root=` 会匹配不上
    if let Ok(text) = std::fs::read_to_string(&ini_path).map(|t| tm_core::naming::strip_bom(&t).to_string()) {
        // 主题：仅当新配置还是默认（跟随系统）时才采纳旧值，避免覆盖用户新选择
        if cfg.theme == Theme::System {
            if let Some(t) = parse_ini_theme(&text) {
                if t != Theme::System {
                    cfg.theme = t;
                    report.theme_from_ini = true;
                }
            }
        }
        // 目录：仅当新配置尚未登记时采纳（C# LoadDir：目录不存在则忽略该行）
        if cfg.trainer_dir.is_none() {
            if let Some(p) = parse_ini_root(&text) {
                let abs = std::fs::canonicalize(&p).unwrap_or_else(|_| Path::new(&p).to_path_buf());
                cfg.trainer_dir = Some(dir_ref(&abs, portable));
                report.dir_from_ini = true;
            }
        }
    }

    // C# LoadDir 兜底链：ini 缺失 → D:\Trainer 存在则用它 → 否则 exe 目录。
    // 迁移语义 = 把兜底结果固化进新配置，保证与 C# 同样的"永远有个目录"。
    if cfg.trainer_dir.is_none() {
        let fallback = Path::new("D:\\Trainer");
        if fallback.is_dir() {
            let abs = std::fs::canonicalize(fallback).unwrap_or_else(|_| fallback.to_path_buf());
            cfg.trainer_dir = Some(dir_ref(&abs, portable));
            report.dir_from_fallback = true;
        } else {
            cfg.trainer_dir = Some(dir_ref(&portable.root, portable));
            report.dir_from_fallback = true;
        }
    }

    // ---- GameNames.txt（C# LoadGameNames 416：补充/覆盖内置映射）----
    // 只补缺：不覆盖用户在新配置里已登记的映射（大小写不敏感判重，同 OrdinalIgnoreCase）。
    let names_path = portable.root.join("GameNames.txt");
    if let Ok(text) = std::fs::read_to_string(&names_path) {
        for (k, v) in parse_game_names_txt(&text) {
            let dup = cfg
                .game_names
                .keys()
                .any(|ek| ek.eq_ignore_ascii_case(&k));
            if !dup {
                cfg.game_names.insert(k, v);
                report.game_names_added += 1;
            }
        }
    }

    report
}

/// 便捷包装：迁移 + 有变化且目录可写时落盘。返回迁移报告。
pub fn migrate_and_save(
    portable: &Portable,
    cfg: &mut Config,
    store: &tm_core::config::Store,
    writable: bool,
) -> MigrationReport {
    let report = migrate_legacy(portable, cfg);
    let changed = report.dir_from_ini
        || report.dir_from_fallback
        || report.theme_from_ini
        || report.game_names_added > 0;
    if changed && writable {
        let _ = store.save(cfg);
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_core::config::Store;

    fn temp_portable(tag: &str) -> Portable {
        let d = std::env::temp_dir().join(format!(
            "tm_migrate_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        Portable::new(d)
    }

    #[test]
    fn empty_root_falls_back() {
        let p = temp_portable("fallback");
        let mut cfg = Config::default();
        let report = migrate_legacy(&p, &mut cfg);
        assert!(report.dir_from_fallback);
        // 无 ini 无 GameNames → 走 C# LoadDir 兜底链（D:\Trainer 或 exe 目录），必有值
        let dir = cfg.trainer_dir.expect("兜底后 trainer_dir 必为 Some");
        assert!(!dir.absolute.is_empty());
        if Path::new("D:\\Trainer").is_dir() {
            assert_eq!(dir.absolute, r"D:\Trainer");
        } else {
            assert_eq!(dir.absolute, crate::automation::clean_path(&p.root));
        }
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn ini_root_and_theme_adopted() {
        let p = temp_portable("ini");
        let sub = p.root.join("修改器");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            p.root.join("TrainerManager.ini"),
            format!("Root={}\r\nTheme=dark\r\n", sub.display()),
        )
        .unwrap();
        let mut cfg = Config::default();
        let report = migrate_legacy(&p, &mut cfg);
        assert!(report.dir_from_ini);
        assert!(report.theme_from_ini);
        assert_eq!(cfg.theme, Theme::Dark);
        // 配置里存的是 clean 形态（无 \\?\ 前缀）
        let expected = crate::automation::clean_path(&sub.canonicalize().unwrap());
        assert_eq!(cfg.trainer_dir.as_ref().unwrap().absolute, expected);
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn existing_config_not_overwritten() {
        let p = temp_portable("keep");
        std::fs::write(p.root.join("TrainerManager.ini"), "Root=C:\\不存在\r\nTheme=light\r\n").unwrap();
        std::fs::write(p.root.join("GameNames.txt"), "Hollow Knight=空洞骑士\nDusklight= twilight\r\n").unwrap();
        let mut cfg = Config::default();
        cfg.theme = Theme::Dark; // 用户已选 → 不被 ini 覆盖
        cfg.game_names.insert("Hollow Knight".into(), "自定义".into());
        let report = migrate_legacy(&p, &mut cfg);
        assert_eq!(cfg.theme, Theme::Dark);
        assert!(!report.theme_from_ini);
        // 已存在的键不被覆盖，缺失的补入
        assert_eq!(cfg.game_names["Hollow Knight"], "自定义");
        assert_eq!(cfg.game_names.get("Dusklight").map(|s| s.as_str()), Some("twilight"));
        assert_eq!(report.game_names_added, 1);
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn bom_ini_first_line_still_parsed() {
        let p = temp_portable("bom");
        let sub = p.root.join("修改器");
        std::fs::create_dir_all(&sub).unwrap();
        // C# SaveIni 用 Encoding.UTF8 写出 → 带 BOM，Root 在首行
        std::fs::write(
            p.root.join("TrainerManager.ini"),
            format!("\u{feff}Root={}\r\nTheme=dark\r\n", sub.display()),
        )
        .unwrap();
        let mut cfg = Config::default();
        let report = migrate_legacy(&p, &mut cfg);
        assert!(report.dir_from_ini, "带 BOM 的 Root= 行必须被采纳");
        let expected = crate::automation::clean_path(&sub.canonicalize().unwrap());
        assert_eq!(cfg.trainer_dir.as_ref().unwrap().absolute, expected);
        assert_eq!(cfg.theme, Theme::Dark);
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn ini_root_missing_dir_ignored() {
        let p = temp_portable("missing");
        std::fs::write(p.root.join("TrainerManager.ini"), "Root=Z:\\没有这个盘\r\n").unwrap();
        let mut cfg = Config::default();
        let report = migrate_legacy(&p, &mut cfg);
        assert!(!report.dir_from_ini);
        assert!(report.dir_from_fallback); // 走兜底
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn migrate_and_save_persists() {
        let p = temp_portable("persist");
        std::fs::write(p.root.join("TrainerManager.ini"), "Theme=light\r\n").unwrap();
        let mut cfg = Config::default();
        let store = Store::new(p.data_dir());
        let report = migrate_and_save(&p, &mut cfg, &store, true);
        assert!(report.theme_from_ini);
        let (loaded, src) = store.load();
        assert_eq!(src, tm_core::config::LoadSource::Current);
        assert_eq!(loaded.theme, Theme::Light);
        std::fs::remove_dir_all(&p.root).unwrap();
    }
}