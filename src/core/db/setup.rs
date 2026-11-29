use std::{
    fs,
    path::Path,
};

use sea_orm::{
    ConnectionTrait,
    Database,
    DatabaseConnection,
    DbErr,
    TransactionTrait,
};
use tracing::{
    error,
    info,
    warn,
};

const CREATE_LYRICS_TABLE_SQL: &str = r"
CREATE TABLE IF NOT EXISTS lyrics (
    id BIGINT PRIMARY KEY,
    filename TEXT NOT NULL,
    source TEXT NOT NULL DEFAULT 'amll-db',
    timestamp BIGINT NOT NULL,
    track_names JSON NOT NULL,
    artist_names JSON NOT NULL,
    album_names JSON NOT NULL,
    normalized_track_names JSON NOT NULL,
    normalized_artist_names JSON NOT NULL,
    normalized_album_names JSON NOT NULL,
    ncm_music_ids JSON NOT NULL,
    qq_music_ids JSON NOT NULL,
    apple_music_ids JSON NOT NULL,
    spotify_ids JSON NOT NULL,
    isrcs JSON NOT NULL,
    author_ids JSON NOT NULL,
    author_usernames JSON NOT NULL,
    lyric_text TEXT NOT NULL,
    bg_vocal_text TEXT NOT NULL,
    raw_ttml TEXT NOT NULL
);
";

const CREATE_META_INFO_TABLE_SQL: &str = r"
CREATE TABLE IF NOT EXISTS meta_info (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

const CREATE_LYRICS_FTS_TABLE_SQL: &str = r"
CREATE VIRTUAL TABLE IF NOT EXISTS lyrics_fts USING fts5(
    filename UNINDEXED,
    lyric_text,
    bg_vocal_text,
    tokenize = 'trigram'
);
";

const FTS_TRIGGERS: [&str; 3] = [
    r"
    CREATE TRIGGER IF NOT EXISTS lyrics_ai AFTER INSERT ON lyrics BEGIN
        INSERT INTO lyrics_fts(rowid, filename, lyric_text, bg_vocal_text)
        VALUES (new.id, new.filename, new.lyric_text, new.bg_vocal_text);
    END;
    ",
    r"
    CREATE TRIGGER IF NOT EXISTS lyrics_ad AFTER DELETE ON lyrics BEGIN
        DELETE FROM lyrics_fts WHERE rowid = old.id;
    END;
    ",
    r"
    CREATE TRIGGER IF NOT EXISTS lyrics_au AFTER UPDATE ON lyrics BEGIN
        DELETE FROM lyrics_fts WHERE rowid = old.id;
        INSERT INTO lyrics_fts(rowid, filename, lyric_text, bg_vocal_text)
        VALUES (new.id, new.filename, new.lyric_text, new.bg_vocal_text);
    END;
    ",
];

/// 私库迁移：给 `lyrics` 表加 `source` 列并建 `(source, filename)` 唯一索引
///
/// SQLite 不支持 `ADD COLUMN IF NOT EXISTS`，重复执行 ALTER 会报 duplicate column name；
/// 只忽略该错误，其余错误正常上抛，即实现幂等
async fn migrate_source_column(db: &DatabaseConnection) -> Result<(), DbErr> {
    if let Err(e) = db
        .execute_unprepared("ALTER TABLE lyrics ADD COLUMN source TEXT NOT NULL DEFAULT 'amll-db'")
        .await
        && !e.to_string().contains("duplicate column name")
    {
        return Err(e);
    }

    db.execute_unprepared(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_lyrics_source_filename ON lyrics(source, filename)",
    )
    .await?;

    Ok(())
}

/// 公库更名：旧数据统一为 amll-db；UPDATE 条件保证可重复执行
async fn migrate_amll_db_source(db: &DatabaseConnection) -> Result<(), DbErr> {
    db.execute_unprepared("UPDATE lyrics SET source='amll-db' WHERE source='public'")
        .await?;
    Ok(())
}

/// 移除旧表的 filename 全局唯一约束，允许不同来源使用同一个文件名
///
/// SQLite 的表级 UNIQUE 不能直接 DROP；事务内重建表，保留行 ID、内容和现有 FTS 行。
/// 原表上的 FTS 触发器先移除，在 `init_db` 后半段统一重建，避免复制期间重复写 FTS。
async fn migrate_source_filename_unique(db: &DatabaseConnection) -> Result<(), DbErr> {
    let indexes = db
        .query_all_raw(sea_orm::Statement::from_string(
            db.get_database_backend(),
            "PRAGMA index_list('lyrics')",
        ))
        .await?;
    let mut has_global_filename_unique = false;
    for index in indexes {
        if index.try_get::<i64>("", "unique")? == 0 {
            continue;
        }
        let name = index.try_get::<String>("", "name")?;
        let columns = db
            .query_all_raw(sea_orm::Statement::from_string(
                db.get_database_backend(),
                format!("PRAGMA index_info('{}')", name.replace('\'', "''")),
            ))
            .await?;
        if columns.len() == 1 && columns[0].try_get::<String>("", "name")? == "filename" {
            has_global_filename_unique = true;
            break;
        }
    }
    if !has_global_filename_unique {
        return Ok(());
    }

    let txn = db.begin().await?;
    for trigger in ["lyrics_ai", "lyrics_ad", "lyrics_au"] {
        txn.execute_unprepared(&format!("DROP TRIGGER IF EXISTS {trigger}"))
            .await?;
    }
    txn.execute_unprepared(&CREATE_LYRICS_TABLE_SQL.replace(
        "CREATE TABLE IF NOT EXISTS lyrics (",
        "CREATE TABLE lyrics_source_migration (",
    ))
    .await?;
    txn.execute_unprepared(
        "INSERT INTO lyrics_source_migration (
            id, filename, source, timestamp, track_names, artist_names, album_names,
            normalized_track_names, normalized_artist_names, normalized_album_names,
            ncm_music_ids, qq_music_ids, apple_music_ids, spotify_ids, isrcs,
            author_ids, author_usernames, lyric_text, bg_vocal_text, raw_ttml
        ) SELECT
            id, filename, source, timestamp, track_names, artist_names, album_names,
            normalized_track_names, normalized_artist_names, normalized_album_names,
            ncm_music_ids, qq_music_ids, apple_music_ids, spotify_ids, isrcs,
            author_ids, author_usernames, lyric_text, bg_vocal_text, raw_ttml
        FROM lyrics",
    )
    .await?;
    txn.execute_unprepared("DROP TABLE lyrics").await?;
    txn.execute_unprepared("ALTER TABLE lyrics_source_migration RENAME TO lyrics")
        .await?;
    txn.execute_unprepared(
        "CREATE UNIQUE INDEX idx_lyrics_source_filename ON lyrics(source, filename)",
    )
    .await?;
    txn.commit().await?;
    Ok(())
}

pub async fn init_db(db_url: &str) -> Result<DatabaseConnection, DbErr> {
    if let Some(file_path) = db_url.strip_prefix("sqlite://")
        && let Some(parent) = Path::new(file_path).parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
        && let Err(e) = fs::create_dir_all(parent)
    {
        error!("Failed to create database directory {parent:?}: {e}");
    }

    let db = Database::connect(db_url).await?;

    db.execute_unprepared("PRAGMA journal_mode=WAL;").await?;
    db.execute_unprepared("PRAGMA synchronous=NORMAL;").await?;
    db.execute_unprepared(CREATE_LYRICS_TABLE_SQL).await?;
    db.execute_unprepared(CREATE_META_INFO_TABLE_SQL).await?;
    migrate_source_column(&db).await?;
    migrate_amll_db_source(&db).await?;
    migrate_source_filename_unique(&db).await?;
    // 替代旧 UNIQUE 自带的文件名索引，上传重名检查仍可直接按 filename 查询。
    db.execute_unprepared("CREATE INDEX IF NOT EXISTS idx_lyrics_filename ON lyrics(filename)")
        .await?;

    let fts_res = db.execute_unprepared(CREATE_LYRICS_FTS_TABLE_SQL).await;

    if let Err(e) = fts_res {
        warn!("Failed to create FTS5 table (might not be supported by sqlite build): {e}");
    } else {
        let _ = db
            .execute_unprepared(
                "DROP TRIGGER IF EXISTS lyrics_ad; DROP TRIGGER IF EXISTS lyrics_au;",
            )
            .await;
        for t in FTS_TRIGGERS {
            if let Err(e) = db.execute_unprepared(t).await {
                warn!("Failed to create FTS trigger: {e}");
            }
        }
    }

    info!("Database setup completed successfully");
    Ok(db)
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
