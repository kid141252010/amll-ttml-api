//! 外部歌词库同步：等待同步完成并返回每源计数。

use axum::{
    body::Bytes,
    extract::{
        RawQuery,
        State,
    },
    http::HeaderMap,
    response::{
        IntoResponse,
        Response,
    },
};

use super::handler::{
    is_early_data,
    verify_webhook_auth,
};
use crate::{
    api::shared::{
        auth::no_store,
        dto::ApiSuccess,
        external_sync::parse_external_source,
    },
    core::error::AppError,
    services::{
        AppState,
        external_sync::ExternalSyncResults,
    },
};

pub async fn handle_sync_external(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    no_store(
        sync_external(&state, &headers, query.as_deref(), &body)
            .await
            .into_response(),
    )
}

async fn sync_external(
    state: &AppState,
    headers: &HeaderMap,
    query: Option<&str>,
    body: &[u8],
) -> Result<ApiSuccess<ExternalSyncResults>, AppError> {
    if is_early_data(headers) {
        return Err(AppError::TooEarly);
    }
    let secret = state.sync_secret.as_deref().ok_or_else(|| {
        AppError::InternalServerError(
            "SYNC_SECRET environment variable is not configured on the server.".into(),
        )
    })?;
    if !verify_webhook_auth(headers, body, secret) {
        return Err(AppError::Unauthorized);
    }
    let source = parse_external_source(query)?;
    Ok(ApiSuccess(state.external_syncer.sync(source).await))
}
