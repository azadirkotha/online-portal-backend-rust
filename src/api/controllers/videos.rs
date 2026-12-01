use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::json;

use crate::models::public_video::{self, DEFAULT_LIMIT, MAX_LIMIT, MAX_PER_CATEGORY, PER_CATEGORY};
use crate::state::AppState;

fn server_error(e: sqlx::Error) -> Response {
    eprintln!("videos api error: {e:?}");
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Something went wrong"}))).into_response()
}

fn not_found(what: &str) -> Response {
    (StatusCode::NOT_FOUND, Json(json!({"error": format!("{what} not found")}))).into_response()
}

#[derive(Deserialize)]
pub struct VideoQuery {
    pub page: Option<i64>,
    /// slides / items per page (default 12, max 50)
    pub limit: Option<i64>,
}

impl VideoQuery {
    fn page(&self) -> i64 {
        self.page.unwrap_or(1).clamp(1, 1000)
    }
    fn limit(&self) -> i64 {
        self.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
    }
}

/// GET /api/videos?limit=12&page=1 : newest videos of the whole site (home page carousel)
pub async fn all(State(state): State<AppState>, Query(q): Query<VideoQuery>) -> Response {
    let (page, limit) = (q.page(), q.limit());
    let load = public_video::all(&state.db_pool, &state.config.public_base_url, page, limit);
    match state.cache.json(format!("videos|all|{page}|{limit}"), load).await {
        Ok(res) => res,
        Err(e) => server_error(e),
    }
}

/// GET /api/categories/:slug/videos?limit=12&page=1 : category page carousel / "see more" list
pub async fn category_videos(State(state): State<AppState>, Path(slug): Path<String>, Query(q): Query<VideoQuery>) -> Response {
    let (page, limit) = (q.page(), q.limit());
    let key = format!("videos|cat|{slug}|{page}|{limit}");
    let load = public_video::for_category(&state.db_pool, &state.config.public_base_url, &slug, page, limit);
    match state.cache.json_opt(key, load).await {
        Ok(Some(res)) => res,
        Ok(None) => not_found("Category"),
        Err(e) => server_error(e),
    }
}

/// GET /api/tags/:slug/videos?limit=12&page=1 : tag page carousel
pub async fn tag_videos(State(state): State<AppState>, Path(slug): Path<String>, Query(q): Query<VideoQuery>) -> Response {
    let (page, limit) = (q.page(), q.limit());
    let key = format!("videos|tag|{slug}|{page}|{limit}");
    let load = public_video::for_tag(&state.db_pool, &state.config.public_base_url, &slug, page, limit);
    match state.cache.json_opt(key, load).await {
        Ok(Some(res)) => res,
        Ok(None) => not_found("Tag"),
        Err(e) => server_error(e),
    }
}

#[derive(Deserialize)]
pub struct ByCategoryQuery {
    /// videos per category (default 7, max 20)
    pub per: Option<i64>,
}

/// GET /api/videos/by-category?per=7 : the video page (every category with its newest videos)
pub async fn by_category(State(state): State<AppState>, Query(q): Query<ByCategoryQuery>) -> Response {
    let per = q.per.unwrap_or(PER_CATEGORY).clamp(1, MAX_PER_CATEGORY);
    let load = public_video::by_category(&state.db_pool, &state.config.public_base_url, per);
    match state.cache.json(format!("videos|by-category|{per}"), load).await {
        Ok(res) => res,
        Err(e) => server_error(e),
    }
}