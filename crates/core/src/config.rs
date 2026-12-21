//! 配置持久化：Serde JSON + 备份链（当前→上次→每日）+ schema 迁移（契约 §3、坑 1 对策）。
//! 写入一律"临时文件 + 原子替换"；只读目录由 `Portable::probe_writable` 在上层把关。
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const SCHEMA_VERSION: u32 = 1;
pub const DAILY_KEEP_DAYS: i64 = 7;

/// 登记目录双形态（绝对路径 + 便携相对路径，兼容盘符漂移）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DirRef {
    pub absolute: String,
    #[serde(default)]
    pub portable_rel: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Dark,
    Light,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Config {
    pub schema_version: u32,
    #[serde(default)]
    pub trainer_dir: Option<DirRef>,
    #[serde(default)]
    pub install_dirs: Vec<DirRef>,
    #[serde(default)]
    pub theme: Theme,
    /// 原 GameNames.txt（中英映射）。
    #[serde(default)]
    pub game_names: BTreeMap<String, String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            schema_version: SCHEMA_VERSION,
            trainer_dir: None,
            install_dirs: Vec::new(),
            theme: Theme::default(),
            game_names: BTreeMap::new(),
        }
    }
}

/// schema 迁移：旧版本配置升版（阶段 4 的旧文件迁移也复用本函数）。
pub fn migrate(cfg: Config) -> Config {
    if cfg.schema_version < SCHEMA_VERSION {
        Config {
            schema_version: SCHEMA_VERSION,
            ..cfg
        }
    } else {
        cfg
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum LoadSource {
    Current,
    Backup,
    Daily,
    Default,
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Store { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    pub fn load(&self) -> (Config, LoadSource) {
        if let Some(c) = read_cfg(&self.path("config.json")) {
            return (c, LoadSource::Current);
        }
        if let Some(c) = read_cfg(&self.path("config.backup.json")) {
            return (c, LoadSource::Backup);
        }
        let daily = self.dir.join("config.daily");
        if let Ok(mut entries) = std::fs::read_dir(&daily) {
            let mut files: Vec<PathBuf> = entries
                .by_ref()
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
                .collect();
            files.sort();
            if let Some(p) = files.last() {
                if let Some(c) = read_cfg(p) {
                    return (c, LoadSource::Daily);
                }
            }
        }
        (Config::default(), LoadSource::Default)
    }

    /// 原子保存 + 备份链滚动 + 每日备份保留 7 天。
    pub fn save(&self, cfg: &Config) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let current = self.path("config.json");
        if current.exists() {
            let _ = std::fs::copy(&current, self.path("config.backup.json"));
        }
        let json = serde_json::to_string_pretty(cfg)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = self.path("config.tmp");
        std::fs::write(&tmp, &json)?;
        std::fs::rename(&tmp, &current)?;

        let today = chrono::Local::now().date_naive();
        let daily_dir = self.dir.join("config.daily");
        std::fs::create_dir_all(&daily_dir).ok();
        let daily_path = daily_dir.join(format!("{}.json", today.format("%Y-%m-%d")));
        if !daily_path.exists() {
            std::fs::write(&daily_path, &json).ok();
        }
        if let Ok(entries) = std::fs::read_dir(&daily_dir) {
            for e in entries.flatten() {
                let p = e.path();
                let stale = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                    .map(|d| (today - d).num_days() > DAILY_KEEP_DAYS)
                    .unwrap_or(false);
                if stale {
                    std::fs::remove_file(&p).ok();
                }
            }
        }
        Ok(())
    }
}

fn read_cfg(p: &Path) -> Option<Config> {
    let text = std::fs::read_to_string(p).ok()?;
    serde_json::from_str::<Config>(&text).ok().map(migrate)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "tm_config_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn empty_dir_gives_default() {
        let d = temp_dir("default");
        let (cfg, src) = Store::new(&d).load();
        assert_eq!(src, LoadSource::Default);
        assert_eq!(cfg.schema_version, SCHEMA_VERSION);
        assert_eq!(cfg.theme, Theme::System);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn save_then_load_current() {
        let d = temp_dir("roundtrip");
        let mut cfg = Config::default();
        cfg.theme = Theme::Dark;
        cfg.game_names.insert("Hollow Knight".into(), "空洞骑士".into());
        Store::new(&d).save(&cfg).unwrap();
        let (loaded, src) = Store::new(&d).load();
        assert_eq!(src, LoadSource::Current);
        assert_eq!(loaded.theme, Theme::Dark);
        assert_eq!(loaded.game_names["Hollow Knight"], "空洞骑士");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn backup_chain_fallback() {
        let d = temp_dir("backup");
        let store = Store::new(&d);
        // 第一份配置（成为后续 backup）
        let mut v1 = Config::default();
        v1.theme = Theme::Light;
        store.save(&v1).unwrap();
        // 第二份配置：v1 进入 backup
        let mut v2 = Config::default();
        v2.theme = Theme::Dark;
        store.save(&v2).unwrap();
        // 损坏当前配置 → 回退 backup（Light）
        std::fs::write(d.join("config.json"), b"{corrupt").unwrap();
        let (loaded, src) = store.load();
        assert_eq!(src, LoadSource::Backup);
        assert_eq!(loaded.theme, Theme::Light);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn daily_prune_keeps_seven() {
        let d = temp_dir("daily");
        let daily = d.join("config.daily");
        std::fs::create_dir_all(&daily).unwrap();
        let today = chrono::Local::now().date_naive();
        let old = today - chrono::Duration::days(10);
        std::fs::write(daily.join(format!("{}.json", old.format("%Y-%m-%d"))), "{}").unwrap();
        std::fs::write(daily.join(format!("{}.json", today.format("%Y-%m-%d"))), "{}").unwrap();
        Store::new(&d)
            .save(&Config::default())
            .unwrap();
        let kept: Vec<String> = std::fs::read_dir(&daily)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(kept.len(), 1);
        assert!(kept[0].contains(&today.format("%Y-%m-%d").to_string()));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn migrate_bumps_schema() {
        let mut old = Config::default();
        old.schema_version = 0;
        assert_eq!(migrate(old).schema_version, SCHEMA_VERSION);
    }
}