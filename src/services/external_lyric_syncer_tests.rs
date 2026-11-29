use std::sync::{
    Arc,
    atomic::{
        AtomicUsize,
        Ordering,
    },
};

use sea_orm::{
    ConnectionTrait,
    EntityTrait,
    IntoActiveModel,
};
use tokio::sync::Notify;

use super::*;
use crate::{
    core::{
        LyricId,
        db::{
            entity,
            setup::init_db,
        },
    },
    services::sync_service::build_entity_from_ttml,
    utils::ttml::TTMLFormatResult,
};

const TTML: &str = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="00:01.000" end="00:02.000">external lyric</p></div></body></tt>"#;

async fn store_with_row() -> DbLyricStore {
    let conn = init_db("sqlite::memory:").await.unwrap();
    let parsed = ttml_processor::parse_ttml(TTML).unwrap();
    let mut model = build_entity_from_ttml("external.ttml", TTML, &parsed);
    model.source = LyricSource::AmLyrics.as_str().to_string();
    model.id = LyricId::from_source_filename(LyricSource::AmLyrics, "external.ttml")
        .get()
        .cast_signed();
    entity::Entity::insert(model.into_active_model())
        .exec(&conn)
        .await
        .unwrap();
    DbLyricStore::new(conn)
}

async fn warm_caches(store: &DbLyricStore) {
    store
        .ttml_cache
        .insert("cached.ttml".to_string(), "stale".to_string())
        .await;
    store
        .formatted_lyric_cache
        .insert("cached.ttml".to_string(), TTMLFormatResult::default())
        .await;
}

fn results(result: ExternalSyncResult) -> ExternalSyncResults {
    std::iter::once(("am-lyrics".to_string(), result)).collect()
}

#[test]
fn schedule_defaults_overrides_and_disable_values() {
    let default = ExternalSyncConfig::from_values(None, None);
    assert!(default.enabled);
    assert_eq!(default.interval, Duration::from_hours(6));
    for value in ["0", "false", " FALSE "] {
        assert!(!ExternalSyncConfig::from_values(Some(value), None).enabled);
    }
    assert_eq!(
        ExternalSyncConfig::from_values(Some("true"), Some("2")).interval,
        Duration::from_hours(2)
    );
    for hours in ["0", "-1", "invalid", "18446744073709551615"] {
        assert_eq!(
            ExternalSyncConfig::from_values(None, Some(hours)).interval,
            Duration::from_hours(6)
        );
    }
}

#[test]
fn missing_proxy_reuses_shared_client() {
    let shared = Client::new();
    let client = client_from_proxy_value(&shared, None);
    assert!(matches!(client, Cow::Borrowed(client) if std::ptr::eq(client, &raw const shared)));
}

#[test]
fn empty_proxy_reuses_shared_client() {
    let shared = Client::new();
    for value in ["", " ", " \t\r\n "] {
        let client = client_from_proxy_value(&shared, Some(value));
        assert!(matches!(client, Cow::Borrowed(client) if std::ptr::eq(client, &raw const shared)));
    }
}

#[test]
fn socks5h_proxy_builds_dedicated_client() {
    let shared = Client::new();
    for value in ["socks5h://127.0.0.1:1082", " socks5h://127.0.0.1:1082 "] {
        let client = client_from_proxy_value(&shared, Some(value));
        assert!(matches!(client, Cow::Owned(_)));
    }
}

#[test]
fn http_and_https_proxies_build_dedicated_clients() {
    let shared = Client::new();
    for value in ["http://127.0.0.1:8080", "https://127.0.0.1:8443"] {
        let client = client_from_proxy_value(&shared, Some(value));
        assert!(matches!(client, Cow::Owned(_)));
    }
}

#[test]
fn invalid_proxy_reuses_shared_client_without_panicking() {
    let shared = Client::new();
    for value in [
        "not-a-url",
        "not a proxy url",
        "http://[invalid",
        "socks5h://127.0.0.1:invalid",
        "socks5h:///path",
        "ftp://127.0.0.1:21",
    ] {
        let client = client_from_proxy_value(&shared, Some(value));
        assert!(matches!(client, Cow::Borrowed(client) if std::ptr::eq(client, &raw const shared)));
    }
}

#[tokio::test]
async fn any_committed_change_refreshes_index_and_both_caches() {
    for result in [
        ExternalSyncResult {
            added: 1,
            ..Default::default()
        },
        ExternalSyncResult {
            updated: 1,
            ..Default::default()
        },
        ExternalSyncResult {
            deleted: 1,
            ..Default::default()
        },
        ExternalSyncResult {
            added: 1,
            error: Some("another entry failed".to_string()),
            ..Default::default()
        },
    ] {
        let store = store_with_row().await;
        warm_caches(&store).await;
        let syncer = ExternalLyricSyncer::with_runner(store.clone(), move |_| {
            let result = result.clone();
            Box::pin(async move { results(result) })
        });
        syncer.sync(None).await;
        assert_eq!(store.lyric_count(), 1);
        assert!(store.ttml_cache.get("cached.ttml").await.is_none());
        assert!(
            store
                .formatted_lyric_cache
                .get("cached.ttml")
                .await
                .is_none()
        );
    }
}

#[tokio::test]
async fn unchanged_or_failed_sync_keeps_index_and_caches() {
    for result in [
        ExternalSyncResult {
            skipped: 1,
            ..Default::default()
        },
        ExternalSyncResult {
            failed: 1,
            error: Some("upstream unavailable".to_string()),
            ..Default::default()
        },
    ] {
        let store = store_with_row().await;
        warm_caches(&store).await;
        let syncer = ExternalLyricSyncer::with_runner(store.clone(), move |_| {
            let result = result.clone();
            Box::pin(async move { results(result) })
        });
        syncer.sync(None).await;
        assert_eq!(store.lyric_count(), 0);
        assert!(store.ttml_cache.get("cached.ttml").await.is_some());
        assert!(
            store
                .formatted_lyric_cache
                .get("cached.ttml")
                .await
                .is_some()
        );
    }
}

#[tokio::test]
async fn index_rebuild_failure_keeps_previous_snapshot_and_cache() {
    let store = store_with_row().await;
    store.rebuild_index().await.unwrap();
    let previous = store.index.load_full();
    warm_caches(&store).await;
    store
        .conn
        .execute_unprepared("UPDATE lyrics SET track_names='invalid json'")
        .await
        .unwrap();
    let syncer = ExternalLyricSyncer::with_runner(store.clone(), |_| {
        Box::pin(async {
            results(ExternalSyncResult {
                updated: 1,
                ..Default::default()
            })
        })
    });
    syncer.sync(None).await;
    assert!(Arc::ptr_eq(&previous, &store.index.load_full()));
    assert!(store.ttml_cache.get("cached.ttml").await.is_some());
    assert!(
        store
            .formatted_lyric_cache
            .get("cached.ttml")
            .await
            .is_some()
    );
}

#[tokio::test]
async fn concurrent_requests_are_serialized_across_clones() {
    let store = store_with_row().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let syncer = ExternalLyricSyncer::with_runner(store, {
        let (calls, started, release) = (calls.clone(), started.clone(), release.clone());
        move |_| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            let (started, release) = (started.clone(), release.clone());
            Box::pin(async move {
                if call == 0 {
                    started.notify_one();
                    release.notified().await;
                }
                results(ExternalSyncResult::default())
            })
        }
    });
    let first = tokio::spawn({
        let syncer = syncer.clone();
        async move { syncer.sync(Some(LyricSource::AmLyrics)).await }
    });
    started.notified().await;
    let second = tokio::spawn({
        let syncer = syncer.clone();
        async move { syncer.sync(None).await }
    });
    tokio::task::yield_now().await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    release.notify_one();
    first.await.unwrap();
    second.await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn disabled_sync_never_calls_runner_or_starts_schedule() {
    let store = store_with_row().await;
    let mut syncer = ExternalLyricSyncer::with_runner(store, |_| panic!("disabled runner"));
    syncer.config.enabled = false;
    let all = syncer.sync(None).await;
    assert_eq!(all.len(), 2);
    assert!(
        all.values()
            .all(|result| result.error.as_deref().unwrap().contains("disabled"))
    );
    let selected = syncer.sync(Some(LyricSource::TtmlHub)).await;
    assert_eq!(selected.keys().collect::<Vec<_>>(), ["ttml-hub"]);
    syncer.run_periodic().await;
}
