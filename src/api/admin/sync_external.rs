//! 管理员手动同步外部歌词库，复用私库上传的 `ADMIN_SECRET`。

use axum::{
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

use crate::{
    api::shared::{
        auth::{
            authorize_bearer,
            no_store,
        },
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
) -> Response {
    no_store(
        sync_external(&state, &headers, query.as_deref())
            .await
            .into_response(),
    )
}

async fn sync_external(
    state: &AppState,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<ApiSuccess<ExternalSyncResults>, AppError> {
    authorize_bearer(headers, state.admin_secret.as_deref(), "ADMIN_SECRET")?;
    let source = parse_external_source(query)?;
    Ok(ApiSuccess(state.external_syncer.sync(source).await))
}

#[cfg(test)]
#[path = "sync_external_tests.rs"]
mod tests;
