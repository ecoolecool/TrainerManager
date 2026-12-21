//! 便携优先路径解析（契约 §3）：data/、cache/、plugins/ 默认 exe 旁子目录；
//! 实例哈希派生管道名与 WebView2 user_data_folder；盘符漂移双形态解析。
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// 实例哈希：sha256(lower(绝对路径)) 前 8 个十六进制字符。
pub fn hash8(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    h.finalize()
        .iter()
        .take(4)
        .map(|b| format!("{:02x}", b))
        .collect()
}

#[derive(Debug, Clone)]
pub struct Portable {
    pub root: PathBuf,
}

impl Portable {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Portable { root: root.into() }
    }

    /// exe 所在目录（绿色便携：一切状态都挂在它下面）。
    pub fn from_exe_dir() -> Self {
        let root = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        Portable { root }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.root.join("data")
    }
    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }
    pub fn plugins_dir(&self) -> PathBuf {
        self.root.join("plugins")
    }

    pub fn instance_hash(&self) -> String {
        hash8(&self.root.to_string_lossy().to_lowercase())
    }

    /// WebView2 user_data_folder：每实例隔离（坑 2）。
    pub fn webview_dir(&self) -> PathBuf {
        self.cache_dir()
            .join(format!("webview2_{}", self.instance_hash()))
    }

    /// 启动时探测 data/ 可写性（只读便携目录 → 只读模式）。
    pub fn probe_writable(&self) -> bool {
        let dir = self.data_dir();
        if std::fs::create_dir_all(&dir).is_err() {
            return false;
        }
        let probe = dir.join(".wtest");
        let ok = std::fs::write(&probe, b"x").is_ok();
        if ok {
            let _ = std::fs::remove_file(&probe);
        }
        ok
    }
}

/// 修改器目录双形态解析：绝对路径存在→用之；否则试 portable_rel（盘符漂移容错）。
pub fn resolve_dir(
    absolute: &Path,
    portable_rel: Option<&Path>,
    root: &Path,
) -> Option<PathBuf> {
    if absolute.exists() {
        return Some(absolute.to_path_buf());
    }
    if let Some(rel) = portable_rel {
        let p = root.join(rel);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash8_stable_and_short() {
        let a = hash8("D:\\Trainer");
        assert_eq!(a, hash8("D:\\Trainer"));
        assert_eq!(a.len(), 8);
        assert_ne!(a, hash8("D:\\Other"));
        // 实例哈希才做大小写归一（instance_hash 内部 lower）
        assert_eq!(
            Portable::new("D:\\Trainer").instance_hash(),
            Portable::new("d:\\trainer").instance_hash()
        );
    }

    #[test]
    fn dirs_under_root() {
        let p = Portable::new("X:/portable");
        assert_eq!(p.data_dir(), PathBuf::from("X:/portable/data"));
        assert!(p.webview_dir().to_string_lossy().contains("webview2_"));
    }

    #[test]
    fn probe_writable_on_temp() {
        let dir = std::env::temp_dir().join(format!("tm_probe_{}", std::process::id()));
        let p = Portable::new(dir.clone());
        assert!(p.probe_writable());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_dir_drive_drift() {
        let root = std::env::temp_dir().join(format!("tm_resolve_{}", std::process::id()));
        let rel_dir = root.join("games").join("Warm Snow");
        std::fs::create_dir_all(&rel_dir).unwrap();

        // 绝对路径不存在（盘符漂移），相对形态命中
        let got = resolve_dir(
            Path::new("Z:/nowhere/Warm Snow"),
            Some(Path::new("games/Warm Snow")),
            &root,
        );
        assert_eq!(got, Some(rel_dir.clone()));

        // 绝对路径存在优先
        let got2 = resolve_dir(&rel_dir, Some(Path::new("games/Warm Snow")), &root);
        assert_eq!(got2, Some(rel_dir));

        // 都不存在 → None（上层提示重选，不静默改配置）
        assert_eq!(
            resolve_dir(Path::new("Z:/nope"), Some(Path::new("games/nope")), &root),
            None
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}