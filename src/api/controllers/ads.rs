use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
    Json,
};
use serde::Deserialize;
use serde_json::json;

use crate::models::ad;
use crate::state::AppState;

#[derive(Deserialize)]
pub struct AdsQuery {
    /// home | category | tag | article | site. Leave out for every page.
    /// "site" holds the places shown on every page (the popup).
    pub page: Option<String>,
}

/// GET /api/ads?page=home : the live ads for each place on that page, e.g.
///   { "page": "home", "slots": { "home_banner_1": [ { id, kind, alt, image, click_url, new_tab } ], "home_box_1": [], ... } }
/// GET /api/ads?page=site : { "page": "site", "slots": { "site_popup": [ { ... } ] } }
/// A place can hold several ads (campaigns running at once). Banners and boxes: the site shows one of them,
/// picked at random. Popup: the site shows the ones the visitor has not seen yet, one per visit.
pub async fn list(
    State(state): State<AppState>,
    Query(q): Query<AdsQuery>,
) -> Response {
    let page = q.page.as_deref().map(str::trim).filter(|p| !p.is_empty());
    if let Some(p) = page {
        if !ad::PAGES.iter().any(|(k, _)| *k == p) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "page must be home, category, tag, article or site"})),
            )
                .into_response();
        }
    }
    let s = &state;
    let page_owned = page.map(str::to_string);
    let key = format!("ads:{}", page.unwrap_or("all"));
    match s.cache
        .json(
            key,
            async {
                let slots = ad::public_slots(
                    &s.db_pool,
                    &s.config.public_base_url,
                    page_owned.as_deref(),
                )
                .await?;

                Ok(json!({
                    "page": page_owned,
                    "slots": slots
                }))
            },
        )
        .await
    {
        Ok(response) => response,
        Err(e) => {
            eprintln!("advertisement listing failed: {e:?}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// GET /api/ads/:id/click : counts the click, then sends the visitor to the advertiser.
/// It only ever redirects to the address stored with the ad (never to anything taken from the request).
pub async fn click(State(state): State<AppState>, Path(id): Path<i32>) -> Response {
    match ad::link_for(&state.db_pool, id).await {
        Ok(Some(link)) => {
            state.ads.click(id);
            let mut resp = Redirect::temporary(&link).into_response();
            let h = resp.headers_mut();
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            h.insert("x-robots-tag", HeaderValue::from_static("noindex, nofollow"));
            resp
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            eprintln!("ad click lookup failed: {e:?}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[derive(Deserialize)]
pub struct ImpressionsBody {
    #[serde(default)]
    pub ids: Vec<i32>,
}

/// POST /api/ads/impressions  { "ids": [3, 5, 8] } : the ads that were shown on a page view (counted in memory).
pub async fn impressions(State(state): State<AppState>, Json(body): Json<ImpressionsBody>) -> StatusCode {
    for id in body.ids.into_iter().take(30) {
        state.ads.impression(id);
    }
    StatusCode::NO_CONTENT
}