//! 领域模型（C# `Entry`/`FlingInfo`/`FlingFile`/平台标记 的等价物）。
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;

/// 未整理散落在根目录的修改器归属组（与 C# `AddEntry("(未整理)", f)` 对齐）。
pub const UNSORTED: &str = "(未整理)";

/// 平台安装标记（C# `gamePlatform` 字典的三种值 + null=未安装）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Platform {
    Steam,
    Epic,
    Pc,
}

impl Platform {
    pub fn as_str(self) -> &'static str {
        match self {
            Platform::Steam => "Steam",
            Platform::Epic => "Epic",
            Platform::Pc => "PC",
        }
    }
}

/// v5.33 胶囊徽章种类：新增 / 更新。
/// v0.9.16：Fling 仅用于渲染（FLiNG 有未确认新版本，C# 图块"有新版本"红标
/// / 左列表红胶囊的等价物），不会写入 _recent_marks.txt（parse 不识别）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BadgeKind {
    New,
    Upd,
    Fling,
}

impl BadgeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            BadgeKind::New => "new",
            BadgeKind::Upd => "upd",
            BadgeKind::Fling => "fling",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "new" => Some(BadgeKind::New),
            "upd" => Some(BadgeKind::Upd),
            _ => None,
        }
    }
}

/// 一条修改器文件记录（C# `Entry`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrainerEntry {
    pub game: String,
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub modified: chrono::NaiveDateTime,
}

/// FLiNG 检查结果（C# `FlingInfo`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlingInfo {
    pub link: String,
    pub has_update: bool,
    /// 用户已看过新版本（缓存第 5 列）。
    pub seen: bool,
    pub modified: Option<chrono::NaiveDateTime>,
}

/// FLiNG 帖子附件文件（C# `FlingFile`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlingFile {
    pub url: String,
    pub title: String,
    pub date: Option<chrono::NaiveDate>,
}

/// 平台扫描的纯数据快照：由 `tm-platform` 读注册表/目录后构造，
/// `core::detect` 只做规则计算，不碰 Win32。
#[derive(Debug, Clone, Default)]
pub struct ScanSnapshot {
    /// `appmanifest_*.acf` 得到的 appid 字符串集合。
    pub steam_installed_ids: HashSet<String>,
    /// Epic manifests / installations.jsonl 得到的 DisplayName+AppName+目录名。
    pub epic_names: Vec<String>,
    /// GamePaths.txt 登记且存在的自定义安装目录（根目录本身）。
    pub custom_dirs: Vec<PathBuf>,
    /// 各登记根目录下的一级子目录名（C# `DetectPlatforms` 2748：
    /// 第三方游戏按其根目录下的游戏文件夹名打 PC 标记，而非根目录名）。
    pub pc_dirs: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badge_kind_roundtrip() {
        assert_eq!(BadgeKind::parse("new"), Some(BadgeKind::New));
        assert_eq!(BadgeKind::parse("upd"), Some(BadgeKind::Upd));
        assert_eq!(BadgeKind::parse("old"), None);
        assert_eq!(BadgeKind::New.as_str(), "new");
        assert_eq!(BadgeKind::Upd.as_str(), "upd");
    }

    #[test]
    fn platform_str_stable() {
        assert_eq!(Platform::Steam.as_str(), "Steam");
        assert_eq!(Platform::Epic.as_str(), "Epic");
        assert_eq!(Platform::Pc.as_str(), "PC");
    }
}