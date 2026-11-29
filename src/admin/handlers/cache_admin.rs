use askama::Template;
use axum::{
    extract::State,
    response::{IntoResponse, Redirect, Response},
    Extension, Form,
};
use serde::Deserialize;
use tower_sessions::Session;

use crate::admin::csrf;
use crate::admin::helpers::{build_layout, flash, forbidden, render};
use crate::admin::middleware::CurrentAdmin;
use crate::admin::views::Layout;
use crate::state::AppState;

#[derive(Template)]
#[template(path = "admin/system/cache.html")]
struct CacheTemplate {
    layout: Layout,
    enabled: bool,
    hits: u64,
    misses: u64,
    hit_rate: String,
    entries: u64,
    size: String,
    clears: u64,
    last_clear: String,
    pending_views: u64,
    flushed_views: u64,
    ad_pending_views: u64,
    ad_pending_clicks: u64,
    ad_saved_views: u64,
    ad_saved_clicks: u64,
    max_mb: u64,
    flush_secs: u64,
    can_write: bool,
}

fn human_bytes(b: u64) -> String {
    if b >= 1024 * 1024 {
        format!("{:.1} MB", b as f64 / 1048576.0)
    } else {
        format!("{:.1} KB", b as f64 / 1024.0)
    }
}

pub async fn show(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    session: Session,
) -> Response {
    if !admin.has("settings:read") {
        return forbidden();
    }
    let s = state.cache.stats().await;
    let total = s.hits + s.misses;
    let hit_rate = if total == 0 { "n/a".to_string() } else { format!("{:.1}%", s.hits as f64 * 100.0 / total as f64) };
    let last_clear = if s.last_clear_unix == 0 {
        "never since the server started".to_string()
    } else {
        let ago = crate::cache::now_unix().saturating_sub(s.last_clear_unix);
        if ago < 60 { format!("{ago} seconds ago") } else { format!("{} minutes ago", ago / 60) }
    };

    let (ad_pending_views, ad_pending_clicks) = state.ads.pending_total();
    let (ad_saved_views, ad_saved_clicks) = state.ads.flushed_total();
    let layout = build_layout(&session, &admin).await;
    render(CacheTemplate {
        layout,
        enabled: s.enabled,
        hits: s.hits,
        misses: s.misses,
        hit_rate,
        entries: s.entries,
        size: human_bytes(s.size_bytes),
        clears: s.clears,
        last_clear,
        pending_views: state.views.pending_total(),
        flushed_views: state.views.flushed_total(),
        ad_pending_views,
        ad_pending_clicks,
        ad_saved_views,
        ad_saved_clicks,
        max_mb: state.config.cache_max_mb,
        flush_secs: state.config.view_flush_secs,
        can_write: admin.has("settings:write"),
    })
}

#[derive(Deserialize)]
pub struct ClearForm {
    csrf_token: String,
}

/// The change-detecting middleware clears the cache after any POST; this route exists so the button has
/// something harmless to post to.
pub async fn clear(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    session: Session,
    Form(f): Form<ClearForm>,
) -> Response {
    if !admin.has("settings:write") || !csrf::verify(&session, &f.csrf_token).await {
        return forbidden();
    }
    state.cache.clear();
    flash(&session, "The public cache was cleared. Pages are rebuilt from the database on the next visit.").await;
    Redirect::to("/cache").into_response()
}
