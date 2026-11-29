pub use core::db::setup::init_db;

use axum::{
    Router,
    extract::DefaultBodyLimit,
    middleware::{
        from_fn,
        from_fn_with_state,
    },
    routing::{
        get,
        post,
    },
};
use sentry_tower::{
    NewSentryLayer,
    SentryHttpLayer,
};
use tower_http::trace::{
    DefaultMakeSpan,
    TraceLayer,
};
use tracing::Level;

pub use crate::{
    analytics::{
        Analytics,
        AnalyticsConfig,
        AnalyticsTasks,
    },
    services::AppState,
};
use crate::{
    core::error::AppError,
    utils::cors::create_cors_layer,
};

mod analytics;
mod api;
mod core;
mod services;
mod utils;
mod webui;

#[cfg(test)]
mod wire_format_tests;

/// 同一套 v1 路由挂载的两个前缀
///
/// 请求统计按它区分客户端走的是哪个前缀，以后决定是否下线某个前缀时要用
pub(crate) const API_PREFIXES: [&str; 2] = ["/v1", "/api/v1"];

pub fn create_app(state: AppState) -> Router {
    let v1_routes = Router::new()
        .route("/status", get(api::status::handler::handle_status))
        .route("/version", get(api::status::handler::handle_status))
        .route("/lyrics/get", get(api::get::handler::handle_get))
        .route("/lyrics/search", get(api::search::handler::handle_search))
        .route("/lyrics/list", get(api::list::handler::handle_list))
        .route("/lrclib/search", get(api::lrclib::handler::handle_search))
        .route("/lrclib/get", get(api::lrclib::handler::handle_get))
        .route(
            "/lrclib/get/{id}",
            get(api::lrclib::handler::handle_get_by_id),
        )
        .route(
            "/webhook/sync",
            post(api::webhook::handler::handle_webhook_sync),
        )
        .route(
            "/webhook/sync-external",
            post(api::webhook::external::handle_sync_external),
        )
        .route(
            "/admin/sync-external",
            post(api::admin::sync_external::handle_sync_external),
        )
        .route(
            "/admin/analytics/files",
            get(api::admin::handler::handle_list_files),
        )
        .route(
            "/admin/analytics/files/{name}",
            get(api::admin::handler::handle_download_file),
        )
        .route(
            "/admin/lyrics",
            post(api::admin::upload::handle_upload_lyric),
        )
        .route(
            "/admin/lyrics/batch",
            post(api::admin::upload::handle_upload_lyrics_batch)
                .layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        );

    let trace_layer =
        TraceLayer::new_for_http().make_span_with(DefaultMakeSpan::new().level(Level::INFO));

    let mut router = Router::new();
    for prefix in API_PREFIXES {
        router = router.nest(prefix, v1_routes.clone());
    }

    let router = router
        .route("/", get(webui::serve_index))
        .route("/admin", get(webui::serve_admin))
        .route("/app.js", get(webui::serve_app_js))
        .route("/style.css", get(webui::serve_style_css))
        // SPlayer-Next 兼容：{host}/%p/%s.ttml 文件直链
        //（%p 为平台目录名：ncm-lyrics / qq-lyrics / am-lyrics / spotify-lyrics）
        .route(
            "/{platform}/{file}",
            get(api::ttml_file::handler::handle_ttml_file),
        );

    let router = router
        .fallback(|| async { AppError::NotFound })
        .layer(from_fn(api::shared::etag::apply))
        .layer(NewSentryLayer::new_from_top())
        .layer(SentryHttpLayer::new().enable_transaction())
        .layer(create_cors_layer())
        .layer(trace_layer);

    // 请求统计挂在最外层，未启用时不挂载
    let router = match state.analytics.clone() {
        Some(handle) => router.layer(from_fn_with_state(handle, analytics::record)),
        None => router,
    };

    router.with_state(state)
}
