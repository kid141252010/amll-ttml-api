use std::sync::{
    Arc,
    Mutex,
};

use axum::{
    body::{
        Body,
        to_bytes,
    },
    http::{
        Request,
        StatusCode,
        header::{
            AUTHORIZATION,
            CACHE_CONTROL,
        },
    },
};
use hmac::{
    Hmac,
    KeyInit,
    Mac,
};
use serde_json::{
    Value,
    json,
};
use sha2::Sha256;
use tower::ServiceExt;

use crate::{
    API_PREFIXES,
    api::shared::cache::NO_STORE_CACHE_CONTROL,
    core::models::LyricSource,
    create_app,
    init_db,
    services::{
        AppState,
        external_lyric_syncer::ExternalLyricSyncer,
        external_sync::{
            ExternalSyncResult,
            ExternalSyncResults,
        },
    },
};

type Calls = Arc<Mutex<Vec<Option<LyricSource>>>>;

async fn isolated_state() -> (AppState, Calls) {
    let conn = init_db("sqlite::memory:").await.unwrap();
    let mut state =
        AppState::new_with_secret(conn, Some("sync-secret")).with_admin_secret("admin-secret");
    let calls = Calls::default();
    let recorded = calls.clone();
    state.external_syncer = ExternalLyricSyncer::with_runner(state.store.clone(), move |source| {
        recorded.lock().unwrap().push(source);
        Box::pin(async move {
            let sources = source.map_or_else(
                || vec![LyricSource::TtmlHub, LyricSource::AmLyrics],
                |source| vec![source],
            );
            sources
                .into_iter()
                .map(|source| {
                    (
                        source.as_str().to_string(),
                        ExternalSyncResult {
                            added: 1,
                            updated: 2,
                            deleted: 3,
                            skipped: 4,
                            failed: 5,
                            error: (source == LyricSource::AmLyrics)
                                .then(|| "upstream unavailable".into()),
                        },
                    )
                })
                .collect::<ExternalSyncResults>()
        })
    });
    (state, calls)
}

fn request(uri: &str, token: Option<&str>) -> Request<Body> {
    let mut builder = Request::post(uri);
    if let Some(token) = token {
        builder = builder.header(AUTHORIZATION, token);
    }
    builder.body(Body::empty()).unwrap()
}

async fn response(state: &AppState, request: Request<Body>) -> (StatusCode, Value) {
    let response = create_app(state.clone()).oneshot(request).await.unwrap();
    assert_eq!(response.headers()[CACHE_CONTROL], NO_STORE_CACHE_CONTROL);
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn both_external_routes_return_counts_and_forward_source_under_both_prefixes() {
    let (state, calls) = isolated_state().await;
    for prefix in API_PREFIXES {
        for (route, token) in [
            ("webhook", "Bearer sync-secret"),
            ("admin", "Bearer admin-secret"),
        ] {
            for (query, expected) in [
                ("", None),
                ("?source=ttml-hub", Some(LyricSource::TtmlHub)),
                ("?source=am-lyrics", Some(LyricSource::AmLyrics)),
            ] {
                let (status, json) = response(
                    &state,
                    request(
                        &format!("{prefix}/{route}/sync-external{query}"),
                        Some(token),
                    ),
                )
                .await;
                assert_eq!(status, StatusCode::OK);
                assert_eq!(json["status"], 200);
                let data = json["data"].as_object().unwrap();
                assert_eq!(data.len(), if expected.is_some() { 1 } else { 2 });
                for (source, result) in data {
                    assert_eq!(result["added"], 1);
                    assert_eq!(result["updated"], 2);
                    assert_eq!(result["deleted"], 3);
                    assert_eq!(result["skipped"], 4);
                    assert_eq!(result["failed"], 5);
                    assert_eq!(
                        result["error"],
                        if source == "am-lyrics" {
                            json!("upstream unavailable")
                        } else {
                            Value::Null
                        }
                    );
                }
                assert_eq!(calls.lock().unwrap().last(), Some(&expected));
            }
        }
    }
    assert_eq!(calls.lock().unwrap().len(), 12);
}

#[tokio::test]
async fn external_routes_use_distinct_secrets_and_authenticate_before_source_validation() {
    let (state, calls) = isolated_state().await;
    for (route, wrong_token) in [
        ("webhook", "Bearer admin-secret"),
        ("admin", "Bearer sync-secret"),
    ] {
        for token in [None, Some("not-bearer"), Some(wrong_token)] {
            let (status, json) = response(
                &state,
                request(
                    &format!("/api/v1/{route}/sync-external?source=private"),
                    token,
                ),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(json["status"], 401);
        }
    }
    assert!(calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn external_routes_report_unconfigured_secrets_without_running_sync() {
    let (mut state, calls) = isolated_state().await;
    state.sync_secret = None;
    state.admin_secret = None;
    for route in ["webhook", "admin"] {
        let (status, json) = response(
            &state,
            request(
                &format!("/api/v1/{route}/sync-external"),
                Some("Bearer any"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(json["error"], "Internal Server Error");
        assert_eq!(json["message"], "An internal error occurred.");
    }
    assert!(calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn external_routes_reject_sources_outside_the_external_libraries() {
    let (state, calls) = isolated_state().await;
    for (route, token) in [
        ("webhook", "Bearer sync-secret"),
        ("admin", "Bearer admin-secret"),
    ] {
        for source in ["private", "amll-db", "public", "all", "unknown", ""] {
            let (status, json) = response(
                &state,
                request(
                    &format!("/api/v1/{route}/sync-external?source={source}"),
                    Some(token),
                ),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{route} {source}");
            assert_eq!(json["status"], 400);
        }
    }
    assert!(calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn external_webhook_rejects_early_data_and_retains_github_hmac_auth() {
    let (state, calls) = isolated_state().await;
    let mut early = request("/api/v1/webhook/sync-external", Some("Bearer sync-secret"));
    early
        .headers_mut()
        .insert("Early-Data", "1".parse().unwrap());
    let (status, _) = response(&state, early).await;
    assert_eq!(status, StatusCode::TOO_EARLY);
    assert!(calls.lock().unwrap().is_empty());

    let body = b"{}";
    let mut mac = Hmac::<Sha256>::new_from_slice(b"sync-secret").unwrap();
    mac.update(body);
    let signature = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
    let signed = Request::post("/api/v1/webhook/sync-external?source=ttml-hub")
        .header("X-Hub-Signature-256", signature.clone())
        .body(Body::from(body.as_slice()))
        .unwrap();
    let (status, _) = response(&state, signed).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(*calls.lock().unwrap(), vec![Some(LyricSource::TtmlHub)]);

    let tampered = Request::post("/api/v1/webhook/sync-external")
        .header("X-Hub-Signature-256", signature)
        .body(Body::from("tampered"))
        .unwrap();
    let (status, _) = response(&state, tampered).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(calls.lock().unwrap().len(), 1);
}
