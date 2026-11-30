//! Live statistics a client can check for their own ad.
//!
//! GET /api/ads/report/{token}  JSON: views, clicks, CTR. Includes the counts not yet written to the
//!                              database, so it is real time. Never cached.
//! GET /api/ads/widget.js       the script the client pastes on their page
//! GET /api/ads/live/{token}    a ready-made page with the widget, to send as a link
//!
//! IMPORTANT: mount these routes OUTSIDE the `cached_get` layer, or the numbers would be up to
//! 60 seconds old.
//! Adjust the `use` lines to your project; it assumes `AppState` has `db_pool` and `ad_counter`.

use axum::{
    extract::{Path, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
    Json,
};
use serde::Serialize;

use crate::models::ad_billing;
use crate::state::AppState;

#[derive(Serialize)]
struct LiveStats {
    title: String,
    status: String,
    starts_on: String,
    ends_on: String,
    impressions: i64,
    clicks: i64,
    ctr_percent: f64,
    /// Unix time of this answer
    updated_at: u64,
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")], "Not found").into_response()
}

pub async fn report(State(state): State<AppState>, Path(token): Path<String>) -> Response {
    if !ad_billing::valid_token(&token) {
        return not_found();
    }
    let row = match ad_billing::report_by_token(&state.db_pool, &token).await {
        Ok(Some(r)) => r,
        Ok(None) => return not_found(),
        Err(e) => {
            eprintln!("ad report failed: {e}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };

    // counts that are still waiting in memory for the next database write
    let (pending_impressions, pending_clicks) = state.ad_counter.pending_for(row.id);
    let impressions = row.impressions + pending_impressions as i64;
    let clicks = row.clicks + pending_clicks as i64;
    let ctr_percent = if impressions > 0 { clicks as f64 * 100.0 / impressions as f64 } else { 0.0 };
    let updated_at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();

    (
        [(header::CACHE_CONTROL, "no-store"), (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")],
        Json(LiveStats { title: row.title, status: row.status, starts_on: row.starts_on, ends_on: row.ends_on, impressions, clicks, ctr_percent, updated_at }),
    )
        .into_response()
}

pub async fn live_page(Path(token): Path<String>) -> Response {
    if !ad_billing::valid_token(&token) {
        return not_found();
    }
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(format!(
            r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta name="robots" content="noindex"><title>Ad statistics</title></head><body style="font-family:system-ui,sans-serif;max-width:28rem;margin:3rem auto;padding:0 1rem"><div data-ad-stats="{token}"></div><script async src="/api/ads/widget.js"></script></body></html>"#
        )),
    )
        .into_response()
}

pub async fn widget_js() -> Response {
    (
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=3600")],
        WIDGET_JS,
    )
        .into_response()
}

const WIDGET_JS: &str = r##"(function () {
  var script = document.currentScript;
  if (!script) {
    var all = document.getElementsByTagName('script');
    for (var i = all.length - 1; i >= 0; i--) {
      if (all[i].src && all[i].src.indexOf('/api/ads/widget.js') !== -1) { script = all[i]; break; }
    }
  }
  if (!script || !script.src) return;
  var base = new URL(script.src, location.href).origin;
  var REFRESH_MS = 15000;

  function el(tag, css, text) {
    var n = document.createElement(tag);
    if (css) n.style.cssText = css;
    if (text !== undefined) n.textContent = text;
    return n;
  }

  function render(root, d) {
    root.textContent = '';
    root.appendChild(el('div', 'font-weight:600;margin-bottom:6px', d.title));
    var grid = el('div', 'display:grid;grid-template-columns:repeat(3,1fr);gap:8px;text-align:center');
    [['Views', d.impressions.toLocaleString()], ['Clicks', d.clicks.toLocaleString()], ['CTR', d.ctr_percent.toFixed(2) + '%']].forEach(function (p) {
      var cell = el('div', 'padding:8px;border:1px solid rgba(128,128,128,.35);border-radius:6px');
      cell.appendChild(el('div', 'font-size:12px;opacity:.7', p[0]));
      cell.appendChild(el('div', 'font-size:20px;font-weight:600', p[1]));
      grid.appendChild(cell);
    });
    root.appendChild(grid);
    root.appendChild(el('div', 'font-size:12px;opacity:.7;margin-top:6px', 'Live \u00b7 updated ' + new Date().toLocaleTimeString()));
  }

  function start(root) {
    if (root.getAttribute('data-ad-stats-ready')) return;
    root.setAttribute('data-ad-stats-ready', '1');
    var token = root.getAttribute('data-ad-stats');
    function load() {
      if (document.hidden) return;
      fetch(base + '/api/ads/report/' + encodeURIComponent(token), { cache: 'no-store' })
        .then(function (r) { if (!r.ok) throw new Error(r.status); return r.json(); })
        .then(function (d) { render(root, d); })
        .catch(function () { root.textContent = 'Statistics are not available right now.'; });
    }
    load();
    setInterval(load, REFRESH_MS);
  }

  function init() {
    var nodes = document.querySelectorAll('[data-ad-stats]');
    for (var i = 0; i < nodes.length; i++) start(nodes[i]);
  }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init); else init();
})();
"##;