//! 生产环境的歌词存储库，负责获取和更新歌词数据

use std::{
    collections::HashMap,
    sync::Arc,
    time::Duration,
};

use arc_swap::ArcSwap;
use moka::future::Cache;
use reqwest::Client;
use sea_orm::DatabaseConnection;
use tokio::sync::Mutex;

use crate::{
    core::{
        LyricId,
        db::queries::{
            fetch_fts_snippets,
            fetch_song_entries,
            find_raw_ttml,
            find_raw_ttml_by_id,
            search_fts,
        },
        error::AppError,
        models::{
            FtsFilter,
            LyricHit,
            LyricIndexDB,
            LyricSource,
            SongEntry,
        },
    },
    services::LyricStore,
    utils::ttml::{
        TTMLFormatResult,
        parse_and_format_ttml,
    },
};

/// 远程兜底层的歌词目录，后面直接拼文件名
const RAW_LYRICS_BASE: &str =
    "https://raw.githubusercontent.com/amll-dev/amll-ttml-db/main/raw-lyrics";

#[derive(Clone)]
pub struct DbLyricStore {
    pub index: Arc<ArcSwap<LyricIndexDB>>,
    pub conn: DatabaseConnection,
    pub client: Client,
    /// 远程兜底层的歌词目录，生产恒为 [`RAW_LYRICS_BASE`]，测试可换成本地服务
    remote_base: Arc<str>,
    pub ttml_cache: Cache<String, String>,
    pub formatted_lyric_cache: Cache<String, TTMLFormatResult>,
    index_refresh_lock: Arc<Mutex<()>>,
}

impl DbLyricStore {
    /// 构造一个从空索引启动的存储
    #[must_use]
    pub fn new(conn: DatabaseConnection) -> Self {
        let client = Client::builder()
            .user_agent("amll-ttml-api/0.1")
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| Client::new());

        let ttml_cache = Cache::builder()
            .max_capacity(10_000)
            .time_to_live(Duration::from_hours(14 * 24))
            .build();

        let formatted_lyric_cache = Cache::builder()
            .max_capacity(10_000)
            .time_to_live(Duration::from_hours(14 * 24))
            .build();

        Self {
            index: Arc::new(ArcSwap::from_pointee(LyricIndexDB::default())),
            conn,
            client,
            remote_base: Arc::from(RAW_LYRICS_BASE),
            ttml_cache,
            formatted_lyric_cache,
            index_refresh_lock: Arc::new(Mutex::new(())),
        }
    }

    /// 替换远程兜底层的歌词目录（测试用，避免真出网）
    #[cfg(test)]
    #[must_use]
    pub fn with_remote_base(mut self, base: &str) -> Self {
        self.remote_base = Arc::from(base);
        self
    }

    /// 当前索引条目数
    #[must_use]
    pub fn lyric_count(&self) -> usize {
        self.index.load().entries.len()
    }

    /// 原子写入新索引
    pub fn swap_index(&self, new_index: LyricIndexDB) {
        self.index.store(Arc::new(new_index));
    }

    /// 使所有的缓存失效
    pub fn invalidate_caches(&self) {
        self.ttml_cache.invalidate_all();
        self.formatted_lyric_cache.invalidate_all();
    }

    /// 从 SQLite 重建内存索引并原子换入，索引是 SQLite 的派生缓存视图
    ///
    /// # Errors
    ///
    /// 查询或组装失败时返回错误，旧索引保持不变
    pub async fn rebuild_index(&self) -> Result<(), AppError> {
        // 各来源可以独立写库，串行重建避免较早的快照覆盖更新后的索引。
        let _guard = self.index_refresh_lock.lock().await;
        let entries = fetch_song_entries(&self.conn).await?;
        let index = tokio::task::spawn_blocking(move || LyricIndexDB::from_entries(entries))
            .await
            .map_err(|e| AppError::InternalServerError(format!("Index assembly failed: {e}")))?;
        self.swap_index(index);
        Ok(())
    }

    /// 同步写库后的统一刷新路径；重建失败时保留原索引及缓存。
    pub async fn refresh_index_and_caches(&self) -> Result<(), AppError> {
        self.rebuild_index().await?;
        self.invalidate_caches();
        Ok(())
    }

    /// 根据文件名获取 TTML 文件内容
    ///
    /// 获取顺序是 缓存 -> 本地数据库 -> GitHub 获取兜底
    pub async fn fetch_lyric_ttml(&self, filename: &str) -> Result<String, AppError> {
        if let Some(cached) = self.ttml_cache.get(filename).await {
            return Ok(cached);
        }

        if let Some(ttml) = find_raw_ttml(&self.conn, filename).await {
            self.ttml_cache
                .insert(filename.to_string(), ttml.clone())
                .await;
            return Ok(ttml);
        }

        let text = fetch_raw_lyric(&self.client, &self.remote_base, filename).await?;
        self.ttml_cache
            .insert(filename.to_string(), text.clone())
            .await;
        Ok(text)
    }

    /// 根据文件名获取解析后的 [`TTMLFormatResult`]，包含纯文本歌词、LRC 歌词和时长
    pub async fn fetch_parsed_lyric(&self, filename: &str) -> Result<TTMLFormatResult, AppError> {
        if let Some(cached) = self.formatted_lyric_cache.get(filename).await {
            return Ok(cached);
        }

        let ttml = self.fetch_lyric_ttml(filename).await?;
        let formatted = parse_and_format_ttml(&ttml);

        self.formatted_lyric_cache
            .insert(filename.to_string(), formatted.clone())
            .await;

        Ok(formatted)
    }

    /// 入库歌词按行 ID 定位，缓存键也使用该 ID。
    pub async fn fetch_entry_ttml(&self, entry: &SongEntry) -> Result<String, AppError> {
        let cache_key = format!("row:{}", entry.id);
        if let Some(cached) = self.ttml_cache.get(&cache_key).await {
            return Ok(cached);
        }
        let text = if let Some(text) = find_raw_ttml_by_id(&self.conn, entry.id).await {
            text
        } else if entry.source == LyricSource::AmllDb {
            fetch_raw_lyric(&self.client, &self.remote_base, entry.filename.as_str()).await?
        } else {
            return Err(AppError::LyricNotFound);
        };
        self.ttml_cache.insert(cache_key, text.clone()).await;
        Ok(text)
    }

    pub async fn fetch_parsed_entry(
        &self,
        entry: &SongEntry,
    ) -> Result<TTMLFormatResult, AppError> {
        let cache_key = format!("row:{}", entry.id);
        if let Some(cached) = self.formatted_lyric_cache.get(&cache_key).await {
            return Ok(cached);
        }
        let ttml = self.fetch_entry_ttml(entry).await?;
        let formatted = parse_and_format_ttml(&ttml);
        self.formatted_lyric_cache
            .insert(cache_key, formatted.clone())
            .await;
        Ok(formatted)
    }

    /// FTS 全文检索
    pub async fn search_lyrics_fts(
        &self,
        keyword: &str,
        filter: &FtsFilter,
    ) -> Result<Vec<LyricHit>, AppError> {
        search_fts(&self.conn, keyword, filter).await
    }

    /// 为一页 FTS 命中补取 snippet
    pub async fn fetch_lyric_snippets(
        &self,
        keyword: &str,
        ids: &[LyricId],
    ) -> Result<HashMap<LyricId, String>, AppError> {
        fetch_fts_snippets(&self.conn, keyword, ids).await
    }
}

/// 从 GitHub 根据指定文件名下载歌词内容
///
/// 只有在缓存和本地数据库都不存在时才应使用
async fn fetch_raw_lyric(client: &Client, base: &str, filename: &str) -> Result<String, AppError> {
    let ttml_url = format!("{base}/{filename}");

    let res = client.get(&ttml_url).send().await?;
    if !res.status().is_success() {
        return Err(AppError::UpstreamError(
            "Failed to fetch lyric file from GitHub".into(),
        ));
    }

    let text = res.text().await?;
    Ok(text)
}

#[expect(clippy::unused_async_trait_impl)]
impl LyricStore for DbLyricStore {
    async fn fetch_lyric_ttml(&self, filename: &str) -> Result<String, AppError> {
        self.fetch_lyric_ttml(filename).await
    }

    async fn fetch_parsed_lyric(&self, filename: &str) -> Result<TTMLFormatResult, AppError> {
        self.fetch_parsed_lyric(filename).await
    }

    async fn fetch_entry_ttml(&self, entry: &SongEntry) -> Result<String, AppError> {
        self.fetch_entry_ttml(entry).await
    }

    async fn fetch_parsed_entry(&self, entry: &SongEntry) -> Result<TTMLFormatResult, AppError> {
        self.fetch_parsed_entry(entry).await
    }

    async fn search_lyrics_fts(
        &self,
        keyword: &str,
        filter: &FtsFilter,
    ) -> Result<Vec<LyricHit>, AppError> {
        self.search_lyrics_fts(keyword, filter).await
    }

    async fn fetch_lyric_snippets(
        &self,
        keyword: &str,
        ids: &[LyricId],
    ) -> Result<HashMap<LyricId, String>, AppError> {
        self.fetch_lyric_snippets(keyword, ids).await
    }

    async fn load_index(&self) -> Arc<LyricIndexDB> {
        self.index.load_full()
    }
}

#[cfg(test)]
#[path = "db_lyric_store_tests.rs"]
mod tests;
