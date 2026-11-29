use std::{
    collections::HashMap,
    sync::Arc,
};

use crate::{
    core::{
        LyricId,
        error::AppError,
        models::{
            FtsFilter,
            LyricHit,
            LyricIndexDB,
            SongEntry,
        },
    },
    utils::ttml::TTMLFormatResult,
};

pub trait LyricStore: Send + Sync {
    async fn fetch_lyric_ttml(&self, filename: &str) -> Result<String, AppError>;
    async fn fetch_parsed_lyric(&self, filename: &str) -> Result<TTMLFormatResult, AppError>;
    /// 生产存储按行 ID 取词，使跨来源同名文件的正文与缓存相互隔离。
    async fn fetch_entry_ttml(&self, entry: &SongEntry) -> Result<String, AppError> {
        self.fetch_lyric_ttml(entry.filename.as_str()).await
    }
    async fn fetch_parsed_entry(&self, entry: &SongEntry) -> Result<TTMLFormatResult, AppError> {
        self.fetch_parsed_lyric(entry.filename.as_str()).await
    }
    /// 返回满足 `filter` 的全部正文命中（不截断），`snippet` 一律为 `None`
    async fn search_lyrics_fts(
        &self,
        keyword: &str,
        filter: &FtsFilter,
    ) -> Result<Vec<LyricHit>, AppError>;
    /// 为给定条目补取 snippet，抽不出上下文的条目不出现在结果里
    async fn fetch_lyric_snippets(
        &self,
        keyword: &str,
        ids: &[LyricId],
    ) -> Result<HashMap<LyricId, String>, AppError>;
    async fn load_index(&self) -> Arc<LyricIndexDB>;
}
