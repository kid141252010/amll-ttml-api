//! 外部歌词库的增量同步。每源独立提交，条目失败保留旧哈希，下一轮继续重试。

use std::{
    collections::{
        BTreeMap,
        HashSet,
    },
    future::Future,
};

use anyhow::{
    Context,
    Result,
    bail,
};
use futures::{
    StreamExt,
    stream,
};
use reqwest::Client;
use sea_orm::{
    ColumnTrait,
    ConnectionTrait,
    DatabaseConnection,
    EntityTrait,
    PaginatorTrait,
    QueryFilter,
    QuerySelect,
    Set,
    TransactionTrait,
};
use serde::{
    Deserialize,
    Deserializer,
    Serialize,
    de::Error as _,
};
use serde_json::{
    Number,
    Value,
};
use sha2::{
    Digest,
    Sha256,
};
use tracing::{
    info,
    warn,
};
use url::Url;

use crate::{
    core::{
        LyricId,
        db::entity::{
            self,
            meta,
        },
        matcher::normalize_name_for_comparison,
        models::LyricSource,
    },
    services::sync_service::{
        build_entity_from_ttml,
        merge_ttml_platform_ids,
    },
};

const TTML_HUB_BASE: &str = "https://2755337087.github.io/ttml-hub";
const AM_LYRICS_BASE: &str = "https://raw.githubusercontent.com/Zennmn/am-lyrics/main";
const CONCURRENT_DOWNLOADS: usize = 10;
const UPSERT_BATCH_SIZE: usize = 500;

pub type ExternalSyncResults = BTreeMap<String, ExternalSyncResult>;
type EntryHashes = BTreeMap<String, String>;

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct ExternalSyncResult {
    pub added: usize,
    pub updated: usize,
    pub deleted: usize,
    pub skipped: usize,
    pub failed: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ExternalSyncResult {
    #[must_use]
    pub const fn changed(&self) -> bool {
        self.added != 0 || self.updated != 0 || self.deleted != 0
    }
}

pub struct ExternalSyncService {
    db: DatabaseConnection,
    client: Client,
}

impl ExternalSyncService {
    #[must_use]
    pub const fn new(db: DatabaseConnection, client: Client) -> Self {
        Self { db, client }
    }

    /// 同步选定来源；每源的错误单独返回，不影响另一来源。
    pub async fn sync(&self, source: Option<LyricSource>) -> ExternalSyncResults {
        let mut results = BTreeMap::new();
        for candidate in [LyricSource::TtmlHub, LyricSource::AmLyrics] {
            if source.is_some_and(|selected| selected != candidate) {
                continue;
            }
            let result = self.sync_source(candidate).await.unwrap_or_else(|error| {
                warn!(
                    source = candidate.as_str(),
                    "External sync failed: {error:#}"
                );
                ExternalSyncResult {
                    error: Some(format!("{error:#}")),
                    ..ExternalSyncResult::default()
                }
            });
            info!(
                source = candidate.as_str(),
                added = result.added,
                updated = result.updated,
                deleted = result.deleted,
                skipped = result.skipped,
                failed = result.failed,
                error = result.error.as_deref(),
                "External lyric sync completed"
            );
            results.insert(candidate.as_str().to_string(), result);
        }
        results
    }

    async fn sync_source(&self, source: LyricSource) -> Result<ExternalSyncResult> {
        let base = source_base(source);
        let snapshot = match source {
            LyricSource::TtmlHub => {
                let manifest: HubManifest = self.get_json(&base, "api/v1/manifest.json").await?;
                if self.hub_revision_is_current(&manifest.revision).await? {
                    let skipped = entity::Entity::find()
                        .filter(entity::Column::Source.eq(source.as_str()))
                        .count(&self.db)
                        .await? as usize;
                    return Ok(ExternalSyncResult {
                        skipped,
                        ..ExternalSyncResult::default()
                    });
                }
                let index: HubIndex = self.get_json(&base, "api/v1/songs.json").await?;
                if index
                    .revision
                    .as_ref()
                    .is_some_and(|revision| *revision != manifest.revision)
                {
                    bail!("TTML Hub manifest and songs revisions do not match");
                }
                ExternalIndex {
                    entries: index.into_entries()?,
                    revision: Some(manifest.revision),
                }
            }
            LyricSource::AmLyrics => {
                let index: AmIndex = self.get_json(&base, "index.json").await?;
                ExternalIndex {
                    entries: index.into_entries()?,
                    revision: None,
                }
            }
            _ => bail!("Unsupported external lyric source: {}", source.as_str()),
        };
        self.sync_snapshot_with(source, snapshot, |entry| {
            let client = self.client.clone();
            let base = base.clone();
            async move {
                let url = append_path(&base, &entry.filename)?;
                Ok(client
                    .get(url)
                    .send()
                    .await?
                    .error_for_status()?
                    .bytes()
                    .await?
                    .to_vec())
            }
        })
        .await
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, base: &str, path: &str) -> Result<T> {
        let url = append_path(base, path)?;
        self.client
            .get(url)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
            .context("Invalid external index JSON")
    }

    async fn hub_revision_is_current(&self, revision: &str) -> Result<bool> {
        let saved = read_meta(&self.db, "external:ttml-hub:revision").await?;
        Ok(saved.as_deref() == Some(revision)
            && entity::Entity::find()
                .filter(entity::Column::Source.eq(LyricSource::TtmlHub.as_str()))
                .count(&self.db)
                .await?
                > 0)
    }

    /// 下载步骤可注入，使增量写库、失败重试与事务测试无需本地 HTTP 服务器。
    async fn sync_snapshot_with<D, F>(
        &self,
        source: LyricSource,
        snapshot: ExternalIndex,
        download: D,
    ) -> Result<ExternalSyncResult>
    where
        D: Fn(IndexEntry) -> F + Send + Sync,
        F: Future<Output = Result<Vec<u8>>> + Send,
    {
        validate_entries(&snapshot.entries)?;
        let key = format!("external:{}:hashes", source.as_str());
        let mut hashes: EntryHashes = match read_meta(&self.db, &key).await? {
            Some(value) => {
                serde_json::from_str(&value).context("Invalid stored external entry hashes")?
            }
            None => BTreeMap::new(),
        };
        let local_files: HashSet<String> = entity::Entity::find()
            .select_only()
            .column(entity::Column::Filename)
            .filter(entity::Column::Source.eq(source.as_str()))
            .into_tuple::<String>()
            .all(&self.db)
            .await?
            .into_iter()
            .collect();
        // 缺失行必须重新下载；没有哈希的现存行也需要校验或删除。
        hashes.retain(|filename, _| local_files.contains(filename));
        for filename in &local_files {
            hashes.entry(filename.clone()).or_default();
        }
        let plan = plan_changes(&hashes, &snapshot.entries);
        let mut result = ExternalSyncResult {
            skipped: plan.unchanged.len(),
            ..ExternalSyncResult::default()
        };
        let downloads = plan.added.into_iter().chain(plan.updated);
        let outcomes = stream::iter(downloads)
            .map(|entry| {
                let response = download(entry.clone());
                async move {
                    let model = response
                        .await
                        .and_then(|bytes| build_checked_entity(source, &entry, &bytes));
                    (entry, model)
                }
            })
            .buffer_unordered(CONCURRENT_DOWNLOADS)
            .collect::<Vec<_>>()
            .await;
        let mut models = Vec::new();
        for (entry, outcome) in outcomes {
            match outcome {
                Ok(model) => {
                    if local_files.contains(&entry.filename) {
                        result.updated += 1;
                    } else {
                        result.added += 1;
                    }
                    hashes.insert(entry.filename, entry.sha256);
                    models.push(model);
                }
                Err(error) => {
                    result.failed += 1;
                    warn!(
                        source = source.as_str(),
                        filename = entry.filename,
                        "External lyric skipped: {error:#}"
                    );
                }
            }
        }

        // 内容、删除与同步游标原子提交，不能出现哈希已更新而歌词未入库的状态。
        let tx = self.db.begin().await?;
        for filenames in plan.deleted.chunks(UPSERT_BATCH_SIZE) {
            let deleted = entity::Entity::delete_many()
                .filter(entity::Column::Source.eq(source.as_str()))
                .filter(entity::Column::Filename.is_in(filenames.iter().cloned()))
                .exec(&tx)
                .await?;
            result.deleted += deleted.rows_affected as usize;
            for filename in filenames {
                hashes.remove(filename);
            }
        }
        batch_upsert(&tx, &models).await?;
        save_meta(&tx, &key, serde_json::to_string(&hashes)?).await?;
        // 失败时清掉旧 revision：空库恢复可能仍使用相同 revision，部分成功后
        // 本地已有行，若保留旧值，下轮就会错误短路而永远漏掉失败条目。
        if let Some(revision) = snapshot.revision {
            let revision_key = format!("external:{}:revision", source.as_str());
            if result.failed == 0 {
                save_meta(&tx, &revision_key, revision).await?;
            } else {
                meta::Entity::delete_by_id(revision_key).exec(&tx).await?;
            }
        }
        tx.commit().await?;
        Ok(result)
    }
}

fn source_base(source: LyricSource) -> String {
    let (key, default) = match source {
        LyricSource::TtmlHub => ("TTML_HUB_BASE", TTML_HUB_BASE),
        _ => ("AM_LYRICS_BASE", AM_LYRICS_BASE),
    };
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default.to_string())
}

/// 每段作为路径数据编码，保留斜杠；避免空格、中文、#、?、% 改变 URL 含义。
fn append_path(base: &str, path: &str) -> Result<Url> {
    validate_path(path)?;
    let mut url = Url::parse(base).context("Invalid external lyric base URL")?;
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|()| anyhow::anyhow!("External base URL cannot contain path segments"))?;
        segments.pop_if_empty();
        for segment in path.split('/') {
            segments.push(segment);
        }
    }
    Ok(url)
}

fn validate_path(path: &str) -> Result<()> {
    if path.contains('\\')
        || path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        bail!("Invalid relative external lyric path: {path:?}");
    }
    Ok(())
}

async fn read_meta(db: &DatabaseConnection, key: &str) -> Result<Option<String>> {
    Ok(meta::Entity::find_by_id(key.to_string())
        .one(db)
        .await?
        .map(|value| value.value))
}

async fn save_meta<C: ConnectionTrait>(db: &C, key: &str, value: String) -> Result<()> {
    meta::Entity::insert(meta::ActiveModel {
        key: Set(key.to_string()),
        value: Set(value),
    })
    .on_conflict(
        sea_orm::sea_query::OnConflict::column(meta::Column::Key)
            .update_column(meta::Column::Value)
            .to_owned(),
    )
    .exec(db)
    .await?;
    Ok(())
}

async fn batch_upsert<C: ConnectionTrait>(db: &C, models: &[entity::Model]) -> Result<()> {
    for chunk in models.chunks(UPSERT_BATCH_SIZE) {
        let models: Vec<entity::ActiveModel> = chunk.iter().cloned().map(Into::into).collect();
        entity::Entity::insert_many(models)
            .on_conflict(
                sea_orm::sea_query::OnConflict::columns([
                    entity::Column::Source,
                    entity::Column::Filename,
                ])
                .update_columns([
                    entity::Column::Timestamp,
                    entity::Column::TrackNames,
                    entity::Column::ArtistNames,
                    entity::Column::AlbumNames,
                    entity::Column::NormalizedTrackNames,
                    entity::Column::NormalizedArtistNames,
                    entity::Column::NormalizedAlbumNames,
                    entity::Column::NcmMusicIds,
                    entity::Column::QqMusicIds,
                    entity::Column::AppleMusicIds,
                    entity::Column::SpotifyIds,
                    entity::Column::Isrcs,
                    entity::Column::AuthorIds,
                    entity::Column::AuthorUsernames,
                    entity::Column::LyricText,
                    entity::Column::BgVocalText,
                    entity::Column::RawTtml,
                ])
                .to_owned(),
            )
            .exec(db)
            .await?;
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct HubManifest {
    revision: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HubIndex {
    schema_version: u32,
    #[serde(default)]
    revision: Option<String>,
    songs: Vec<HubSong>,
}

impl HubIndex {
    fn into_entries(self) -> Result<Vec<IndexEntry>> {
        if self.schema_version != 2 {
            bail!(
                "Unsupported TTML Hub schema version: {}",
                self.schema_version
            );
        }
        Ok(self
            .songs
            .into_iter()
            .map(|song| {
                let mut albums = song.album.into_iter().collect::<Vec<_>>();
                extend_unique(&mut albums, song.albums);
                IndexEntry {
                    filename: song.path,
                    sha256: song.sha256,
                    size_bytes: None,
                    enabled: true,
                    title: song.title,
                    artists: song.artists,
                    albums,
                    apple_music_ids: song.source_ids.apple,
                    qq_music_ids: song.source_ids.qq,
                    ncm_music_ids: song.source_ids.ncm,
                }
            })
            .collect())
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HubSong {
    title: String,
    #[serde(default)]
    artists: Vec<String>,
    #[serde(default)]
    album: Option<String>,
    #[serde(default)]
    albums: Vec<String>,
    #[serde(default)]
    source_ids: HubSourceIds,
    path: String,
    sha256: String,
}

#[derive(Debug, Default, Deserialize)]
struct HubSourceIds {
    #[serde(
        rename = "appleMusicId",
        default,
        deserialize_with = "string_or_strings"
    )]
    apple: Vec<String>,
    #[serde(rename = "qqMusicId", default, deserialize_with = "string_or_strings")]
    qq: Vec<String>,
    #[serde(rename = "ncmMusicId", default, deserialize_with = "string_or_strings")]
    ncm: Vec<String>,
}

fn string_or_strings<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Strings {
        One(String),
        Many(Vec<String>),
    }
    Ok(match Option::<Strings>::deserialize(deserializer)? {
        Some(Strings::One(value)) => vec![value],
        Some(Strings::Many(values)) => values,
        None => Vec::new(),
    })
}

#[derive(Debug, Deserialize)]
struct AmIndex {
    version: u32,
    entries: Vec<AmSong>,
}

impl AmIndex {
    fn into_entries(self) -> Result<Vec<IndexEntry>> {
        if self.version != 1 {
            bail!("Unsupported am-lyrics index version: {}", self.version);
        }
        Ok(self
            .entries
            .into_iter()
            .map(|song| {
                let mut ids = vec![song.apple_music_id];
                extend_unique(&mut ids, song.alternate_ids);
                IndexEntry {
                    filename: song.path,
                    sha256: song.sha256,
                    size_bytes: Some(song.size_bytes),
                    enabled: song.enabled,
                    title: song.title,
                    artists: vec![song.artist],
                    albums: song.album.into_iter().collect(),
                    apple_music_ids: ids,
                    qq_music_ids: Vec::new(),
                    ncm_music_ids: Vec::new(),
                }
            })
            .collect())
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AmSong {
    #[serde(deserialize_with = "integer_id")]
    apple_music_id: String,
    #[serde(default, deserialize_with = "integer_ids")]
    alternate_ids: Vec<String>,
    artist: String,
    title: String,
    #[serde(default)]
    album: Option<String>,
    path: String,
    enabled: bool,
    size_bytes: u64,
    sha256: String,
}

fn integer_id<'de, D: Deserializer<'de>>(deserializer: D) -> std::result::Result<String, D::Error> {
    let number = Number::deserialize(deserializer)?;
    if !number.is_u64() {
        return Err(D::Error::custom(
            "Apple Music ID must be a non-negative JSON integer",
        ));
    }
    Ok(number.to_string())
}

fn integer_ids<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<String>, D::Error> {
    let numbers = Vec::<Number>::deserialize(deserializer)?;
    numbers
        .into_iter()
        .map(|number| {
            if number.is_u64() {
                Ok(number.to_string())
            } else {
                Err(D::Error::custom(
                    "Apple Music ID must be a non-negative JSON integer",
                ))
            }
        })
        .collect()
}

struct ExternalIndex {
    entries: Vec<IndexEntry>,
    revision: Option<String>,
}

#[derive(Clone, Debug)]
struct IndexEntry {
    filename: String,
    sha256: String,
    size_bytes: Option<u64>,
    enabled: bool,
    title: String,
    artists: Vec<String>,
    albums: Vec<String>,
    apple_music_ids: Vec<String>,
    qq_music_ids: Vec<String>,
    ncm_music_ids: Vec<String>,
}

#[derive(Debug, Default)]
struct ChangePlan {
    added: Vec<IndexEntry>,
    updated: Vec<IndexEntry>,
    deleted: Vec<String>,
    unchanged: Vec<IndexEntry>,
}

fn plan_changes(old: &EntryHashes, entries: &[IndexEntry]) -> ChangePlan {
    let mut plan = ChangePlan::default();
    let mut present = HashSet::new();
    for entry in entries.iter().filter(|entry| entry.enabled) {
        present.insert(entry.filename.as_str());
        match old.get(&entry.filename) {
            None => plan.added.push(entry.clone()),
            Some(hash) if *hash == entry.sha256 => plan.unchanged.push(entry.clone()),
            Some(_) => plan.updated.push(entry.clone()),
        }
    }
    plan.deleted = old
        .keys()
        .filter(|filename| !present.contains(filename.as_str()))
        .cloned()
        .collect();
    plan
}

fn validate_entries(entries: &[IndexEntry]) -> Result<()> {
    let mut filenames = HashSet::new();
    for entry in entries {
        validate_path(&entry.filename)?;
        if !filenames.insert(&entry.filename) {
            bail!("Duplicate external lyric path: {}", entry.filename);
        }
    }
    Ok(())
}

fn build_checked_entity(
    source: LyricSource,
    entry: &IndexEntry,
    bytes: &[u8],
) -> Result<entity::Model> {
    if entry
        .size_bytes
        .is_some_and(|expected| expected != bytes.len() as u64)
    {
        bail!("TTML sizeBytes mismatch");
    }
    let digest = hex::encode(Sha256::digest(bytes));
    if !digest.eq_ignore_ascii_case(&entry.sha256) {
        bail!("TTML SHA-256 mismatch");
    }
    let content = std::str::from_utf8(bytes).context("TTML must be UTF-8")?;
    let parsed = ttml_processor::parse_ttml(content).context("Invalid external TTML")?;
    let mut model = build_entity_from_ttml(&entry.filename, content, &parsed);
    model.id = LyricId::from_source_filename(source, &entry.filename)
        .get()
        .cast_signed();
    model.source = source.as_str().to_string();
    merge_ttml_platform_ids(&mut model, &parsed.metadata);
    fallback_names(
        &mut model.track_names,
        &mut model.normalized_track_names,
        std::slice::from_ref(&entry.title),
    );
    fallback_names(
        &mut model.artist_names,
        &mut model.normalized_artist_names,
        &entry.artists,
    );
    fallback_names(
        &mut model.album_names,
        &mut model.normalized_album_names,
        &entry.albums,
    );
    union_ids(&mut model.apple_music_ids, &entry.apple_music_ids);
    union_ids(&mut model.qq_music_ids, &entry.qq_music_ids);
    union_ids(&mut model.ncm_music_ids, &entry.ncm_music_ids);
    Ok(model)
}

fn fallback_names(field: &mut Value, normalized: &mut Value, fallback: &[String]) {
    if field.as_array().is_some_and(|values| {
        values
            .iter()
            .any(|value| value.as_str().is_some_and(|name| !name.trim().is_empty()))
    }) {
        return;
    }
    let names: Vec<&str> = fallback
        .iter()
        .map(String::as_str)
        .filter(|name| !name.trim().is_empty())
        .collect();
    *field = serde_json::json!(names);
    *normalized = serde_json::json!(
        names
            .iter()
            .map(|name| normalize_name_for_comparison(name))
            .collect::<Vec<_>>()
    );
}

fn union_ids(field: &mut Value, indexed: &[String]) {
    let mut values = Vec::new();
    extend_unique(&mut values, indexed.iter().cloned());
    extend_unique(
        &mut values,
        field
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string),
    );
    *field = serde_json::json!(values);
}

fn extend_unique(values: &mut Vec<String>, additions: impl IntoIterator<Item = String>) {
    let mut seen: HashSet<String> = values.iter().cloned().collect();
    for value in additions {
        if !value.trim().is_empty() && seen.insert(value.clone()) {
            values.push(value);
        }
    }
}

#[cfg(test)]
#[path = "external_sync_tests.rs"]
mod tests;
