use std::sync::{
    Arc,
    atomic::{
        AtomicUsize,
        Ordering,
    },
};

use serde_json::json;

use super::*;
use crate::core::db::setup::init_db;

const BARE_TTML: &str = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="00:01.000" end="00:03.000">Hello world</p></div></body></tt>"#;

fn entry(filename: &str, content: &str) -> IndexEntry {
    IndexEntry {
        filename: filename.to_string(),
        sha256: hex::encode(Sha256::digest(content.as_bytes())),
        size_bytes: Some(content.len() as u64),
        enabled: true,
        title: "Index Song".to_string(),
        artists: vec!["Index Artist".to_string()],
        albums: vec!["Index Album".to_string()],
        apple_music_ids: vec!["123456".to_string(), "654321".to_string()],
        qq_music_ids: Vec::new(),
        ncm_music_ids: Vec::new(),
    }
}

fn snapshot(entries: Vec<IndexEntry>, revision: Option<&str>) -> ExternalIndex {
    ExternalIndex {
        entries,
        revision: revision.map(str::to_string),
    }
}

fn parse_hub_fixture() -> Vec<IndexEntry> {
    serde_json::from_str::<HubIndex>(include_str!("fixtures/ttml-hub-songs.json"))
        .unwrap()
        .into_entries()
        .unwrap()
}

fn parse_am_fixture() -> Vec<IndexEntry> {
    serde_json::from_str::<AmIndex>(include_str!("fixtures/am-lyrics-index.json"))
        .unwrap()
        .into_entries()
        .unwrap()
}

#[test]
fn hub_fixture_accepts_arrays_strings_and_missing_apple_id() {
    let entries = parse_hub_fixture();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].apple_music_ids, ["1411387590", "1438536444"]);
    assert_eq!(entries[0].qq_music_ids, ["004DXFlC0nsTCZ"]);
    assert_eq!(entries[0].ncm_music_ids, ["1293886117"]);
    assert_eq!(entries[0].albums, ["耳朵", "年少有为 - Single"]);
    assert_eq!(entries[1].apple_music_ids, ["1234567890"]);
    assert_eq!(entries[1].qq_music_ids, ["001abc"]);
    assert_eq!(entries[1].ncm_music_ids, ["1002"]);
    assert!(entries[2].apple_music_ids.is_empty());
    assert_eq!(entries[2].qq_music_ids, ["qq-only"]);
}

#[test]
fn am_fixture_keeps_integer_ids_exact_and_disabled_entries_visible_to_planner() {
    let entries = parse_am_fixture();
    assert_eq!(
        entries[0].apple_music_ids,
        ["9007199254740991", "9007199254740990", "74877644"]
    );
    assert_eq!(entries[0].albums, ["Sugao No Watashi"]);
    assert!(!entries[1].enabled);
    assert_eq!(entries[1].apple_music_ids, ["1445840922"]);
    assert!(entries[1].albums.is_empty());
}

#[test]
fn am_integer_ids_never_round_through_floating_point() {
    let mut fixture: Value =
        serde_json::from_str(include_str!("fixtures/am-lyrics-index.json")).unwrap();
    fixture["entries"][0]["appleMusicId"] = json!(9_007_199_254_740_993_u64);
    fixture["entries"][0]["alternateIds"] = json!([18_446_744_073_709_551_615_u64]);
    let entries = serde_json::from_value::<AmIndex>(fixture)
        .unwrap()
        .into_entries()
        .unwrap();
    assert_eq!(
        entries[0].apple_music_ids,
        ["9007199254740993", "18446744073709551615"]
    );
}

#[test]
fn index_versions_and_non_integer_am_ids_are_rejected() {
    let mut hub: Value =
        serde_json::from_str(include_str!("fixtures/ttml-hub-songs.json")).unwrap();
    hub["schemaVersion"] = json!(3);
    assert!(
        serde_json::from_value::<HubIndex>(hub)
            .unwrap()
            .into_entries()
            .is_err()
    );
    let mut am: Value =
        serde_json::from_str(include_str!("fixtures/am-lyrics-index.json")).unwrap();
    am["version"] = json!(2);
    assert!(
        serde_json::from_value::<AmIndex>(am.clone())
            .unwrap()
            .into_entries()
            .is_err()
    );
    for id in [json!(1.5), json!(-1), json!("123")] {
        am["entries"][0]["appleMusicId"] = id;
        assert!(serde_json::from_value::<AmIndex>(am.clone()).is_err());
    }
}

#[test]
fn change_plan_groups_new_changed_removed_unchanged_and_disabled() {
    let mut unchanged = entry("unchanged.ttml", BARE_TTML);
    let changed = entry("changed.ttml", BARE_TTML);
    let added = entry("added.ttml", BARE_TTML);
    let mut disabled = entry("disabled.ttml", BARE_TTML);
    disabled.enabled = false;
    unchanged.sha256 = "same".to_string();
    let old = [
        ("unchanged.ttml", "same"),
        ("changed.ttml", "old"),
        ("removed.ttml", "old"),
        ("disabled.ttml", "old"),
    ]
    .into_iter()
    .map(|(path, hash)| (path.to_string(), hash.to_string()))
    .collect();
    let plan = plan_changes(&old, &[unchanged, changed, added, disabled]);
    assert_eq!(
        plan.added
            .iter()
            .map(|entry| entry.filename.as_str())
            .collect::<Vec<_>>(),
        ["added.ttml"]
    );
    assert_eq!(
        plan.updated
            .iter()
            .map(|entry| entry.filename.as_str())
            .collect::<Vec<_>>(),
        ["changed.ttml"]
    );
    assert_eq!(
        plan.unchanged
            .iter()
            .map(|entry| entry.filename.as_str())
            .collect::<Vec<_>>(),
        ["unchanged.ttml"]
    );
    assert_eq!(plan.deleted, ["disabled.ttml", "removed.ttml"]);
}

#[test]
fn am_without_ttml_ids_uses_exactly_primary_and_alternates_and_name_fallbacks() {
    let indexed = entry("am-lyrics/song.ttml", BARE_TTML);
    let model =
        build_checked_entity(LyricSource::AmLyrics, &indexed, BARE_TTML.as_bytes()).unwrap();
    assert_eq!(model.apple_music_ids, json!(["123456", "654321"]));
    assert_eq!(model.track_names, json!(["Index Song"]));
    assert_eq!(model.artist_names, json!(["Index Artist"]));
    assert_eq!(model.album_names, json!(["Index Album"]));
    assert_eq!(
        model.normalized_track_names,
        json!([normalize_name_for_comparison("Index Song")])
    );
    assert_eq!(
        model.normalized_artist_names,
        json!([normalize_name_for_comparison("Index Artist")])
    );
    assert_eq!(
        model.normalized_album_names,
        json!([normalize_name_for_comparison("Index Album")])
    );
    assert_eq!(model.source, "am-lyrics");
    assert_eq!(
        model.id,
        LyricId::from_source_filename(LyricSource::AmLyrics, &indexed.filename)
            .get()
            .cast_signed()
    );
    assert_eq!(model.filename, indexed.filename);
    assert_eq!(model.raw_ttml, BARE_TTML);
    assert_eq!(model.lyric_text, "Hello world");
}

#[test]
fn ttml_names_take_priority_and_all_metadata_fields_survive_index_merge() {
    let content = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" xmlns:amll="http://www.example.com/ns/amll">
      <head><metadata>
        <amll:meta key="musicName" value="TTML Song"/>
        <amll:meta key="artists" value="TTML Artist"/>
        <amll:meta key="album" value="TTML Album"/>
        <amll:meta key="appleMusicId" value="123456"/>
        <amll:meta key="appleMusicId" value="meta-only"/>
        <amll:meta key="qqMusicId" value="ttml-qq"/>
        <amll:meta key="ncmMusicId" value="ttml-ncm"/>
        <amll:meta key="spotifyId" value="ttml-spotify"/>
        <amll:meta key="isrc" value="US123"/>
        <amll:meta key="ttmlAuthorGithub" value="999"/>
        <amll:meta key="ttmlAuthorGithubLogin" value="author"/>
      </metadata></head><body><div>
      <p begin="00:01.500" end="00:04.000">First line<span ttm:role="x-bg" begin="00:01.500" end="00:03.500">bg vocal</span></p>
      </div></body></tt>"#;
    let mut indexed = entry("lyrics/test.ttml", content);
    indexed.qq_music_ids = vec!["hub-qq".to_string()];
    indexed.ncm_music_ids = vec!["hub-ncm".to_string()];
    for source in [LyricSource::AmLyrics, LyricSource::TtmlHub] {
        let model = build_checked_entity(source, &indexed, content.as_bytes()).unwrap();
        assert_eq!(
            model.apple_music_ids,
            json!(["123456", "654321", "meta-only"])
        );
        assert_eq!(model.qq_music_ids, json!(["hub-qq", "ttml-qq"]));
        assert_eq!(model.ncm_music_ids, json!(["hub-ncm", "ttml-ncm"]));
        assert_eq!(model.spotify_ids, json!(["ttml-spotify"]));
        assert_eq!(model.isrcs, json!(["US123"]));
        assert_eq!(model.track_names, json!(["TTML Song"]));
        assert_eq!(model.artist_names, json!(["TTML Artist"]));
        assert_eq!(model.album_names, json!(["TTML Album"]));
        assert_eq!(model.author_ids, json!(["999"]));
        assert_eq!(model.author_usernames, json!(["author"]));
        assert_eq!(model.bg_vocal_text, "bg vocal");
        assert_eq!(model.raw_ttml, content);
        assert!(model.lyric_text.contains("First line"));
    }
}

#[test]
fn raw_download_bytes_must_match_sha256_and_am_size() {
    let indexed = entry("lyrics/test.ttml", BARE_TTML);
    assert!(build_checked_entity(LyricSource::TtmlHub, &indexed, BARE_TTML.as_bytes()).is_ok());
    let mut bad_hash = indexed.clone();
    bad_hash.sha256 = "0".repeat(64);
    assert!(
        build_checked_entity(LyricSource::TtmlHub, &bad_hash, BARE_TTML.as_bytes())
            .unwrap_err()
            .to_string()
            .contains("SHA-256")
    );
    let mut bad_size = indexed;
    bad_size.size_bytes = Some(1);
    assert!(
        build_checked_entity(LyricSource::AmLyrics, &bad_size, BARE_TTML.as_bytes())
            .unwrap_err()
            .to_string()
            .contains("sizeBytes")
    );
}

#[test]
fn path_join_encodes_each_segment_and_preserves_base_path() {
    let url = append_path(
        "https://example.com/repo/",
        "am-lyrics/歌手 - 歌名 #?% - 123.ttml",
    )
    .unwrap();
    assert_eq!(
        url.as_str(),
        "https://example.com/repo/am-lyrics/%E6%AD%8C%E6%89%8B%20-%20%E6%AD%8C%E5%90%8D%20%23%3F%25%20-%20123.ttml"
    );
    for invalid in [
        "../escape.ttml",
        "/absolute.ttml",
        "lyrics//empty.ttml",
        "lyrics/./dot.ttml",
        "lyrics\\escape.ttml",
    ] {
        assert!(append_path("https://example.com/repo", invalid).is_err());
    }
}

#[tokio::test]
async fn incremental_sync_downloads_only_new_or_changed_and_removes_disabled_in_source() {
    let db = init_db("sqlite::memory:").await.unwrap();
    let service = ExternalSyncService::new(db.clone(), Client::new());
    let first = ["same.ttml", "changed.ttml", "removed.ttml", "disabled.ttml"]
        .map(|name| entry(name, BARE_TTML))
        .to_vec();
    let result = service
        .sync_snapshot_with(LyricSource::AmLyrics, snapshot(first, None), |_| async {
            Ok(BARE_TTML.as_bytes().to_vec())
        })
        .await
        .unwrap();
    assert_eq!(result.added, 4);
    // 同名跨源行必须保留：删除只作用于当前 source。
    let foreign = build_checked_entity(
        LyricSource::TtmlHub,
        &entry("removed.ttml", BARE_TTML),
        BARE_TTML.as_bytes(),
    )
    .unwrap();
    batch_upsert(&db, &[foreign]).await.unwrap();
    let changed_ttml = BARE_TTML.replace("Hello world", "Changed lyrics");
    let mut disabled = entry("disabled.ttml", BARE_TTML);
    disabled.enabled = false;
    let next = vec![
        entry("same.ttml", BARE_TTML),
        entry("changed.ttml", &changed_ttml),
        entry("added.ttml", &changed_ttml),
        disabled,
    ];
    let downloads = Arc::new(AtomicUsize::new(0));
    let result = service
        .sync_snapshot_with(LyricSource::AmLyrics, snapshot(next, None), |entry| {
            downloads.fetch_add(1, Ordering::SeqCst);
            assert!(matches!(
                entry.filename.as_str(),
                "changed.ttml" | "added.ttml"
            ));
            let content = changed_ttml.clone();
            async move { Ok(content.into_bytes()) }
        })
        .await
        .unwrap();
    assert_eq!(
        result,
        ExternalSyncResult {
            added: 1,
            updated: 1,
            deleted: 2,
            skipped: 1,
            ..ExternalSyncResult::default()
        }
    );
    assert_eq!(downloads.load(Ordering::SeqCst), 2);
    let rows = entity::Entity::find().all(&db).await.unwrap();
    assert_eq!(rows.len(), 4);
    assert!(
        rows.iter()
            .any(|row| row.source == "ttml-hub" && row.filename == "removed.ttml")
    );
    assert!(rows.iter().any(|row| row.source == "am-lyrics"
        && row.filename == "changed.ttml"
        && row.lyric_text == "Changed lyrics"));
    let saved: EntryHashes = serde_json::from_str(
        &read_meta(&db, "external:am-lyrics:hashes")
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(saved.len(), 3);
    assert!(!saved.contains_key("disabled.ttml"));
    assert!(!saved.contains_key("removed.ttml"));
}

#[tokio::test]
async fn failed_items_keep_old_content_and_hash_clear_revision_and_retry_next_round() {
    let db = init_db("sqlite::memory:").await.unwrap();
    let service = ExternalSyncService::new(db.clone(), Client::new());
    service
        .sync_snapshot_with(
            LyricSource::TtmlHub,
            snapshot(vec![entry("updated.ttml", BARE_TTML)], Some("old")),
            |_| async { Ok(BARE_TTML.as_bytes().to_vec()) },
        )
        .await
        .unwrap();
    let changed = BARE_TTML.replace("Hello world", "new content");
    let next = vec![
        entry("updated.ttml", &changed),
        entry("new.ttml", &changed),
        entry("good.ttml", BARE_TTML),
    ];
    let result = service
        .sync_snapshot_with(
            LyricSource::TtmlHub,
            snapshot(next.clone(), Some("new")),
            |entry| async move {
                if entry.filename == "new.ttml" {
                    bail!("network failure");
                }
                Ok(BARE_TTML.as_bytes().to_vec())
            },
        )
        .await
        .unwrap();
    assert_eq!(result.added, 1);
    assert_eq!(result.failed, 2);
    assert_eq!(result.updated, 0);
    assert!(result.changed());
    assert_eq!(
        read_meta(&db, "external:ttml-hub:revision")
            .await
            .unwrap()
            .as_deref(),
        None
    );
    assert!(!service.hub_revision_is_current("new").await.unwrap());
    let row = entity::Entity::find()
        .filter(entity::Column::Filename.eq("updated.ttml"))
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.lyric_text, "Hello world");
    let hashes: EntryHashes = serde_json::from_str(
        &read_meta(&db, "external:ttml-hub:hashes")
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        hashes["updated.ttml"],
        entry("updated.ttml", BARE_TTML).sha256
    );
    assert!(!hashes.contains_key("new.ttml"));
    let downloads = AtomicUsize::new(0);
    let result = service
        .sync_snapshot_with(LyricSource::TtmlHub, snapshot(next, Some("new")), |entry| {
            downloads.fetch_add(1, Ordering::SeqCst);
            assert_ne!(entry.filename, "good.ttml");
            let bytes = changed.as_bytes().to_vec();
            async move { Ok(bytes) }
        })
        .await
        .unwrap();
    assert_eq!(result.added, 1);
    assert_eq!(result.updated, 1);
    assert_eq!(result.skipped, 1);
    assert_eq!(result.failed, 0);
    assert_eq!(downloads.load(Ordering::SeqCst), 2);
    assert!(service.hub_revision_is_current("new").await.unwrap());
}

#[tokio::test]
async fn missing_local_rows_are_redownloaded_despite_saved_hashes_and_revision_needs_hub_rows() {
    let db = init_db("sqlite::memory:").await.unwrap();
    let service = ExternalSyncService::new(db.clone(), Client::new());
    save_meta(&db, "external:ttml-hub:revision", "same".to_string())
        .await
        .unwrap();
    assert!(!service.hub_revision_is_current("same").await.unwrap());
    let indexed = entry("missing.ttml", BARE_TTML);
    let hashes = BTreeMap::from([(indexed.filename.clone(), indexed.sha256.clone())]);
    save_meta(
        &db,
        "external:am-lyrics:hashes",
        serde_json::to_string(&hashes).unwrap(),
    )
    .await
    .unwrap();
    let result = service
        .sync_snapshot_with(
            LyricSource::AmLyrics,
            snapshot(vec![indexed], None),
            |_| async { Ok(BARE_TTML.as_bytes().to_vec()) },
        )
        .await
        .unwrap();
    assert_eq!(result.added, 1);
    // 另一个源的行不能满足 Hub revision 短路的本地行数检查。
    assert!(!service.hub_revision_is_current("same").await.unwrap());
}

#[tokio::test]
async fn partially_restored_hub_rows_cannot_reuse_the_same_saved_revision() {
    let db = init_db("sqlite::memory:").await.unwrap();
    let service = ExternalSyncService::new(db.clone(), Client::new());
    let entries = vec![
        entry("good.ttml", BARE_TTML),
        entry("retry.ttml", BARE_TTML),
    ];
    save_meta(&db, "external:ttml-hub:revision", "same".to_string())
        .await
        .unwrap();
    assert!(!service.hub_revision_is_current("same").await.unwrap());
    let result = service
        .sync_snapshot_with(
            LyricSource::TtmlHub,
            snapshot(entries.clone(), Some("same")),
            |entry| async move {
                if entry.filename == "retry.ttml" {
                    bail!("temporary failure");
                }
                Ok(BARE_TTML.as_bytes().to_vec())
            },
        )
        .await
        .unwrap();
    assert_eq!(result.added, 1);
    assert_eq!(result.failed, 1);
    assert_eq!(entity::Entity::find().count(&db).await.unwrap(), 1);
    assert!(!service.hub_revision_is_current("same").await.unwrap());
    let result = service
        .sync_snapshot_with(
            LyricSource::TtmlHub,
            snapshot(entries, Some("same")),
            |entry| async move {
                assert_eq!(entry.filename, "retry.ttml");
                Ok(BARE_TTML.as_bytes().to_vec())
            },
        )
        .await
        .unwrap();
    assert_eq!(result.added, 1);
    assert_eq!(result.skipped, 1);
    assert_eq!(result.failed, 0);
    assert!(service.hub_revision_is_current("same").await.unwrap());
}

#[tokio::test]
async fn database_write_failure_rolls_back_deletions_hashes_and_revision() {
    let db = init_db("sqlite::memory:").await.unwrap();
    let service = ExternalSyncService::new(db.clone(), Client::new());
    service
        .sync_snapshot_with(
            LyricSource::TtmlHub,
            snapshot(vec![entry("old.ttml", BARE_TTML)], Some("old")),
            |_| async { Ok(BARE_TTML.as_bytes().to_vec()) },
        )
        .await
        .unwrap();
    let old_hashes = read_meta(&db, "external:ttml-hub:hashes").await.unwrap();
    db.execute_unprepared(
        "CREATE TRIGGER reject_external_insert BEFORE INSERT ON lyrics BEGIN SELECT RAISE(ABORT, 'test write failure'); END;",
    )
    .await
    .unwrap();
    let result = service
        .sync_snapshot_with(
            LyricSource::TtmlHub,
            snapshot(vec![entry("new.ttml", BARE_TTML)], Some("new")),
            |_| async { Ok(BARE_TTML.as_bytes().to_vec()) },
        )
        .await;
    assert!(result.is_err());
    assert_eq!(
        read_meta(&db, "external:ttml-hub:hashes").await.unwrap(),
        old_hashes
    );
    assert_eq!(
        read_meta(&db, "external:ttml-hub:revision")
            .await
            .unwrap()
            .as_deref(),
        Some("old")
    );
    let rows = entity::Entity::find().all(&db).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].filename, "old.ttml");
}

#[tokio::test]
async fn download_concurrency_is_bounded_at_ten() {
    let db = init_db("sqlite::memory:").await.unwrap();
    let service = ExternalSyncService::new(db, Client::new());
    let entries = (0..25)
        .map(|index| entry(&format!("{index}.ttml"), BARE_TTML))
        .collect();
    let active = AtomicUsize::new(0);
    let peak = AtomicUsize::new(0);
    let result = service
        .sync_snapshot_with(LyricSource::AmLyrics, snapshot(entries, None), |_| async {
            let concurrent = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(concurrent, Ordering::SeqCst);
            tokio::task::yield_now().await;
            active.fetch_sub(1, Ordering::SeqCst);
            Ok(BARE_TTML.as_bytes().to_vec())
        })
        .await
        .unwrap();
    assert_eq!(result.added, 25);
    assert_eq!(peak.load(Ordering::SeqCst), 10);
}
