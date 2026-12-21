//! WebView2 `pf.*` 协议与权限边界（契约 §6）：请求/响应信封、事件、
//! 权限分级、外链域名白名单。QuickJS 运行时与宿主在 `tm-app`，本模块只定义契约。
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("network: {0}")]
    Network(String),
    #[error("decode: {0}")]
    Decode(String),
}

/// 网络注入点：`tm-app` 用 reqwest 实现；单测用 mock。
pub trait Fetcher {
    fn get_text(&self, url: &str) -> Result<String, FetchError>;
    fn get_bytes(&self, url: &str) -> Result<Vec<u8>, FetchError>;
    /// 带 Referer 的二进制下载（C# FLiNG 下载用 `-e "{帖子链接}"`）。
    /// 默认忽略 referer 直接下载，mock 实现无需关心。
    fn get_bytes_ref(&self, url: &str, _referer: Option<&str>) -> Result<Vec<u8>, FetchError> {
        self.get_bytes(url)
    }
}

/// `pf.*` 方法表（§6.2）。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum PfApi {
    HostInfo,
    ConfigGet,
    ConfigSet,
    GamesList,
    GameGet,
    CoversSearch,
    CoversFetch,
    PlatformsScan,
    UpdatesCheck,
    UpdatesDownload,
    DirsGet,
    DirsSet,
    TrainerRun,
    ShellOpen,
    PluginList,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PfRequest {
    pub req_id: String,
    pub api: PfApi,
    pub payload: serde_json::Value,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PfResponse {
    pub req_id: String,
    pub ok: bool,
    pub data: Option<serde_json::Value>,
    pub error: Option<PfError>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PfError {
    pub code: String,
    pub message: String,
}

impl PfError {
    pub fn denied(api: PfApi) -> Self {
        PfError {
            code: "denied".into(),
            message: format!("{:?} not allowed for this tier", api),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostEvent {
    ScanProgress,
    DownloadProgress,
    ConfigChanged,
    ThemeChanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Settings,
    Plugin,
}

/// 权限分级（默认拒绝）：设置页全量；插件面板只读+封面搜索+外链白名单。
pub fn allowed(api: PfApi, tier: Tier) -> bool {
    if tier == Tier::Settings {
        return true;
    }
    matches!(
        api,
        PfApi::HostInfo
            | PfApi::GamesList
            | PfApi::GameGet
            | PfApi::CoversSearch
            | PfApi::CoversFetch
            | PfApi::PlatformsScan
            | PfApi::UpdatesCheck
            | PfApi::ShellOpen
            | PfApi::PluginList
    )
}

/// `pf.shell.open` 域名白名单：仅 https + flingtrainer.com / steampowered.com；
/// 禁 file:// 与任意进程启动（§6.2）。
pub fn is_whitelisted_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let host = host.rsplit('@').next().unwrap_or(&host);
    let host = host.split(':').next().unwrap_or(host);
    host == "flingtrainer.com"
        || host.ends_with(".flingtrainer.com")
        || host == "store.steampowered.com"
        || host.ends_with(".steampowered.com")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_tier_all_allowed() {
        for api in [
            PfApi::TrainerRun,
            PfApi::DirsSet,
            PfApi::ConfigSet,
            PfApi::UpdatesDownload,
        ] {
            assert!(allowed(api, Tier::Settings));
        }
    }

    #[test]
    fn plugin_tier_dangerous_denied() {
        assert!(!allowed(PfApi::TrainerRun, Tier::Plugin));
        assert!(!allowed(PfApi::DirsSet, Tier::Plugin));
        assert!(!allowed(PfApi::ConfigSet, Tier::Plugin));
        assert!(!allowed(PfApi::UpdatesDownload, Tier::Plugin));
        assert!(allowed(PfApi::GamesList, Tier::Plugin));
        assert!(allowed(PfApi::CoversSearch, Tier::Plugin));
    }

    #[test]
    fn url_whitelist() {
        assert!(is_whitelisted_url("https://flingtrainer.com/trainer/"));
        assert!(is_whitelisted_url("https://store.steampowered.com/app/236850/"));
        assert!(!is_whitelisted_url("file:///C:/Windows"));
        assert!(!is_whitelisted_url("http://flingtrainer.com/"));
        assert!(!is_whitelisted_url("https://flingtrainer.com.evil.com/"));
        assert!(!is_whitelisted_url("https://evil.com/?x=https://flingtrainer.com"));
    }

    #[test]
    fn envelope_roundtrip() {
        let req = PfRequest {
            req_id: "r1".into(),
            api: PfApi::GamesList,
            payload: serde_json::json!({"filter": "installed"}),
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: PfRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.req_id, "r1");
        assert_eq!(back.api, PfApi::GamesList);
    }
}