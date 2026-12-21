//! reqwest + tokio 实现的 `Fetcher`（契约：网络依赖只存在于 tm-app；
//! 调用方在工作线程 block_on，UI 线程永不阻塞）。
use std::time::Duration;

use tm_core::plugin_api::{FetchError, Fetcher};

pub struct HttpFetcher {
    rt: tokio::runtime::Runtime,
    client: reqwest::Client,
}

impl HttpFetcher {
    pub fn new() -> Result<Self, String> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .enable_io() // 没有 IO 驱动时 reqwest 建连会 panic（smoke 实测）
            .build()
            .map_err(|e| format!("tokio runtime: {e}"))?;
        let client = reqwest::Client::builder()
            .user_agent("TrainerManager/5.4")
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| format!("reqwest client: {e}"))?;
        Ok(Self { rt, client })
    }
}

impl Fetcher for HttpFetcher {
    fn get_text(&self, url: &str) -> Result<String, FetchError> {
        self.rt.block_on(async {
            let resp = self
                .client
                .get(url)
                .send()
                .await
                .map_err(|e| FetchError::Network(e.to_string()))?;
            if !resp.status().is_success() {
                return Err(FetchError::Network(format!("HTTP {}", resp.status())));
            }
            resp.text().await.map_err(|e| FetchError::Network(e.to_string()))
        })
    }

    fn get_bytes(&self, url: &str) -> Result<Vec<u8>, FetchError> {
        self.rt.block_on(async {
            let resp = self
                .client
                .get(url)
                .send()
                .await
                .map_err(|e| FetchError::Network(e.to_string()))?;
            if !resp.status().is_success() {
                return Err(FetchError::Network(format!("HTTP {}", resp.status())));
            }
            resp.bytes().await.map(|b| b.to_vec()).map_err(|e| FetchError::Network(e.to_string()))
        })
    }

    /// 带 referer + Chrome UA + 120s 超时的下载（C# `DownloadLatest` 3313-3314 的
    /// `curl -L -s --max-time 120 -A <chrome> -e <link>` 等价物）。
    fn get_bytes_ref(&self, url: &str, referer: Option<&str>) -> Result<Vec<u8>, FetchError> {
        let Some(referer) = referer else {
            return self.get_bytes(url);
        };
        self.rt.block_on(async {
            let resp = self
                .client
                .get(url)
                .header(
                    reqwest::header::USER_AGENT,
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
                )
                .header(reqwest::header::REFERER, referer)
                .timeout(Duration::from_secs(120))
                .send()
                .await
                .map_err(|e| FetchError::Network(e.to_string()))?;
            if !resp.status().is_success() {
                return Err(FetchError::Network(format!("HTTP {}", resp.status())));
            }
            resp.bytes().await.map(|b| b.to_vec()).map_err(|e| FetchError::Network(e.to_string()))
        })
    }
}