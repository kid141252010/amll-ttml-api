use sea_orm::{
    ConnectionTrait,
    Database,
    EntityTrait,
    Statement,
};
use tempfile::NamedTempFile;

use super::{
    CREATE_LYRICS_FTS_TABLE_SQL,
    CREATE_LYRICS_TABLE_SQL,
    FTS_TRIGGERS,
    init_db,
    migrate_source_column,
};
use crate::{
    core::{
        LyricId,
        db::entity,
        models::LyricSource,
    },
    services::sync_service::build_entity_from_ttml,
};

const CREATE_OLD_LYRICS_TABLE_SQL: &str = r"
CREATE TABLE IF NOT EXISTS lyrics (
    id BIGINT PRIMARY KEY,
    filename TEXT NOT NULL UNIQUE,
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

#[tokio::test]
async fn migration_is_idempotent() {
    let file = NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}?mode=rwc", file.path().display());

    init_db(&db_url).await.unwrap();
    // 重复执行不报错：ALTER 的 duplicate column 错误被吞掉，索引用 IF NOT EXISTS
    init_db(&db_url).await.unwrap();

    // 复合唯一索引和非唯一文件名索引都存在，且重复启动不会丢失。
    let db = Database::connect(&db_url).await.unwrap();
    let err = db
        .execute_unprepared(
            "CREATE UNIQUE INDEX idx_lyrics_source_filename ON lyrics(source, filename)",
        )
        .await
        .expect_err("index should already exist");
    assert!(err.to_string().contains("already exists"));
    let err = db
        .execute_unprepared("CREATE INDEX idx_lyrics_filename ON lyrics(filename)")
        .await
        .expect_err("filename lookup index should already exist");
    assert!(err.to_string().contains("already exists"));
}

#[tokio::test]
async fn migration_backfills_amll_db() {
    let file = NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}?mode=rwc", file.path().display());
    let db = Database::connect(&db_url).await.unwrap();

    let _ = CREATE_LYRICS_TABLE_SQL;
    db.execute_unprepared(CREATE_OLD_LYRICS_TABLE_SQL)
        .await
        .unwrap();
    db.execute_unprepared(
        r"
            INSERT INTO lyrics (
                id, filename, timestamp, track_names, artist_names, album_names,
                normalized_track_names, normalized_artist_names, normalized_album_names,
                ncm_music_ids, qq_music_ids, apple_music_ids, spotify_ids, isrcs,
                author_ids, author_usernames, lyric_text, bg_vocal_text, raw_ttml
            ) VALUES (
                1, 'old.ttml', 0, '[]', '[]', '[]', '[]', '[]', '[]',
                '[]', '[]', '[]', '[]', '[]', '[]', '[]', '', '', ''
            )
            ",
    )
    .await
    .unwrap();

    migrate_source_column(&db).await.unwrap();

    let row = entity::Entity::find()
        .one(&db)
        .await
        .unwrap()
        .expect("row exists");
    assert_eq!(row.source, "amll-db");
}

#[tokio::test]
async fn startup_migrates_public_and_preserves_rows_and_fts_with_scoped_filenames() {
    let file = NamedTempFile::new().unwrap();
    let db_url = format!("sqlite://{}?mode=rwc", file.path().display());
    let db = Database::connect(&db_url).await.unwrap();
    db.execute_unprepared(CREATE_OLD_LYRICS_TABLE_SQL)
        .await
        .unwrap();
    db.execute_unprepared("ALTER TABLE lyrics ADD COLUMN source TEXT NOT NULL DEFAULT 'public'")
        .await
        .unwrap();
    db.execute_unprepared(CREATE_LYRICS_FTS_TABLE_SQL)
        .await
        .unwrap();
    for trigger in FTS_TRIGGERS {
        db.execute_unprepared(trigger).await.unwrap();
    }
    let ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:amll="http://www.example.com/ns/amll"><head><metadata><amll:meta key="musicName" value="Legacy song"/><amll:meta key="artists" value="Legacy artist"/><amll:meta key="album" value="Legacy album"/><amll:meta key="ttmlAuthorGithub" value="999"/><amll:meta key="ttmlAuthorGithubLogin" value="legacy_author"/></metadata></head><body><div><p begin="00:01.000" end="00:02.000">migration preserved lyric</p></div></body></tt>"#;
    let parsed = ttml_processor::parse_ttml(ttml).unwrap();
    let mut public = build_entity_from_ttml("123-legacy.ttml", ttml, &parsed);
    public.source = "public".to_string();
    let mut private = public.clone();
    private.filename = "private.ttml".to_string();
    private.source = "private".to_string();
    private.id = LyricId::from_private_filename(&private.filename)
        .get()
        .cast_signed();
    for row in [public.clone(), private.clone()] {
        entity::Entity::insert(entity::ActiveModel::from(row))
            .exec(&db)
            .await
            .unwrap();
    }

    let db = init_db(&db_url).await.unwrap();
    // 再跑一次也保留所有行、私库 ID 和 FTS 数据。
    init_db(&db_url).await.unwrap();
    public.source = "amll-db".to_string();
    assert_eq!(
        entity::Entity::find_by_id(public.id)
            .one(&db)
            .await
            .unwrap(),
        Some(public.clone())
    );
    assert_eq!(
        entity::Entity::find_by_id(private.id)
            .one(&db)
            .await
            .unwrap(),
        Some(private)
    );
    let matching_lyrics = db
        .query_all_raw(Statement::from_string(
            db.get_database_backend(),
            "SELECT rowid FROM lyrics_fts WHERE lyrics_fts MATCH 'preserved'",
        ))
        .await
        .unwrap();
    assert_eq!(matching_lyrics.len(), 2);

    let mut external = public;
    external.id = LyricId::from_source_filename(LyricSource::TtmlHub, &external.filename)
        .get()
        .cast_signed();
    external.source = "ttml-hub".to_string();
    external.lyric_text = "external searchable lyric".to_string();
    entity::Entity::insert(entity::ActiveModel::from(external.clone()))
        .exec(&db)
        .await
        .expect("same filename is allowed in a different source");

    let matching_lyrics = db
        .query_all_raw(Statement::from_string(
            db.get_database_backend(),
            "SELECT rowid FROM lyrics_fts WHERE lyrics_fts MATCH 'searchable'",
        ))
        .await
        .unwrap();
    assert_eq!(matching_lyrics.len(), 1);
    assert_eq!(
        matching_lyrics[0].try_get::<i64>("", "rowid").unwrap(),
        external.id
    );
    // 复合唯一约束仍拒绝同来源同文件名，即使 ID 不同。
    external.id += 1;
    assert!(
        entity::Entity::insert(entity::ActiveModel::from(external))
            .exec(&db)
            .await
            .is_err()
    );
}
