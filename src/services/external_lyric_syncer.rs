//! 外部歌词库的同步编排：串行处理触发请求，并复用主词库的索引、缓存刷新路径。

use std::{
    borrow::Cow,
    future::Future,
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use reqwest::Client;
use tokio::sync::Mutex;
use tracing::{
    info,
    warn,
};

use crate::{
    core::models::LyricSource,
    services::{
        db_lyric_store::DbLyricStore,
        external_sync::{
            ExternalSyncResult,
            ExternalSyncResults,
            ExternalSyncService,
        },
    },
};

type ExternalSyncFuture = Pin<Box<dyn Future<Output = ExternalSyncResults> + Send>>;
type ExternalSyncRunner = Arc<dyn Fn(Option<LyricSource>) -> ExternalSyncFuture + Send + Sync>;

#[derive(Clone, Copy)]
struct ExternalSyncConfig {
    enabled: bool,
    interval: Duration,
}

impl ExternalSyncConfig {
    fn from_values(enabled: Option<&str>, hours: Option<&str>) -> Self {
        let enabled = !enabled.is_some_and(|value| {
            let value = value.trim();
            value == "0" || value.eq_ignore_ascii_case("false")
        });
        let hours = hours
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|&hours| hours > 0)
            .unwrap_or(6);
        Self {
            enabled,
            interval: Duration::from_hours(u64::from(hours)),
        }
    }

    fn from_env() -> Self {
        Self::from_values(
            std::env::var("EXTERNAL_SYNC_ENABLED").ok().as_deref(),
            std::env::var("EXTERNAL_SYNC_INTERVAL_HOURS")
                .ok()
                .as_deref(),
        )
    }
}

/// 借用值表示复用共享 client；仅在代理配置有效时构造专用 client。
fn client_from_proxy_value<'a>(shared: &'a Client, proxy: Option<&str>) -> Cow<'a, Client> {
    let Some(proxy_url) = proxy.map(str::trim).filter(|value| !value.is_empty()) else {
        return Cow::Borrowed(shared);
    };
    let client = reqwest::Url::parse(proxy_url)
        .map_err(anyhow::Error::from)
        .and_then(|proxy_url| {
            anyhow::ensure!(
                proxy_url.has_host()
                    && matches!(
                        proxy_url.scheme(),
                        "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
                    ),
                "expected an HTTP(S) or SOCKS proxy URL with a host"
            );
            Ok(Client::builder()
                .user_agent("amll-ttml-api/0.1")
                .timeout(Duration::from_secs(30))
                .proxy(reqwest::Proxy::all(proxy_url)?)
                .build()?)
        });
    match client {
        Ok(client) => Cow::Owned(client),
        Err(error) => {
            warn!(
                ?error,
                "Failed to configure EXTERNAL_SYNC_PROXY; using shared HTTP client"
            );
            Cow::Borrowed(shared)
        }
    }
}

#[derive(Clone)]
pub struct ExternalLyricSyncer {
    store: DbLyricStore,
    lock: Arc<Mutex<()>>,
    runner: ExternalSyncRunner,
    config: ExternalSyncConfig,
}

impl ExternalLyricSyncer {
    #[must_use]
    pub fn new(store: DbLyricStore) -> Self {
        let conn = store.conn.clone();
        let client = client_from_proxy_value(
            &store.client,
            std::env::var("EXTERNAL_SYNC_PROXY").ok().as_deref(),
        )
        .into_owned();
        let mut syncer = Self::with_runner(store, move |source| {
            let service = ExternalSyncService::new(conn.clone(), client.clone());
            Box::pin(async move { service.sync(source).await })
        });
        syncer.config = ExternalSyncConfig::from_env();
        syncer
    }

    /// 注入不出网的同步实现；保持相同的互斥与刷新编排。
    #[must_use]
    pub fn with_runner(
        store: DbLyricStore,
        runner: impl Fn(Option<LyricSource>) -> ExternalSyncFuture + Send + Sync + 'static,
    ) -> Self {
        Self {
            store,
            lock: Arc::new(Mutex::new(())),
            runner: Arc::new(runner),
            config: ExternalSyncConfig::from_values(None, None),
        }
    }

    /// 并发触发依次运行，使同一来源的哈希状态与写库结果保持一致。
    pub async fn sync(&self, source: Option<LyricSource>) -> ExternalSyncResults {
        if !self.config.enabled {
            let sources = source.map_or_else(
                || vec![LyricSource::TtmlHub, LyricSource::AmLyrics],
                |source| vec![source],
            );
            return sources
                .into_iter()
                .map(|source| {
                    (
                        source.as_str().to_string(),
                        ExternalSyncResult {
                            error: Some(
                                "External synchronization is disabled (EXTERNAL_SYNC_ENABLED)."
                                    .to_string(),
                            ),
                            ..Default::default()
                        },
                    )
                })
                .collect();
        }

        let _guard = self.lock.lock().await;
        let results = (self.runner)(source).await;
        if results.values().any(ExternalSyncResult::changed)
            && let Err(error) = self.store.refresh_index_and_caches().await
        {
            warn!("External sync index rebuild failed, keeping previous index: {error:?}");
        }
        results
    }

    /// 首次 tick 立即同步，之后按配置间隔重新读取两源索引。
    pub async fn run_periodic(&self) {
        if !self.config.enabled {
            info!("External lyric synchronization disabled (EXTERNAL_SYNC_ENABLED)");
            return;
        }
        let mut interval = tokio::time::interval(self.config.interval);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            self.sync(None).await;
        }
    }
}

#[cfg(test)]
#[path = "external_lyric_syncer_tests.rs"]
mod tests;
