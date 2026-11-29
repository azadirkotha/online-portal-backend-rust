
use axum::{
    extract::{Request, State},
    http::{header, HeaderName, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use moka::future::Cache;
use serde::Serialize;
use std::{
    collections::HashMap,
    future::Future,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use sqlx::MySqlPool;

use crate::{
    config::AppConfig,
    models::public_news,
    state::AppState,
};

/// Cache duration for advertisement listings.
pub const LISTING: Duration = Duration::from_secs(30);

const DEFAULT_CACHE_MB: u64 = 32;
const SEARCH_MAX_ENTRIES: u64 = 500;
const COMMENT_GATE_MAX_ENTRIES: u64 = 10_000;

/// Current Unix timestamp.
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Cache statistics.
pub struct CacheStats {
    pub enabled: bool,
    pub hits: u64,
    pub misses: u64,
    pub entries: u64,
    pub size_bytes: u64,
    pub clears: u64,
    pub last_clear_unix: u64,
}

#[derive(Default)]
struct CacheMetrics {
    hits: AtomicU64,
    misses: AtomicU64,
    size_bytes: AtomicU64,
    clears: AtomicU64,
    last_clear_unix: AtomicU64,
}

/// Public API cache.
#[derive(Clone)]
pub struct PublicCache {
    pages: Cache<String, Bytes>,
    search: Cache<String, Bytes>,
    comment_gate: Cache<String, ()>,

    enabled: bool,
    max_mb: u64,

    metrics: Arc<CacheMetrics>,
}

fn reply(bytes: Bytes, fresh: bool) -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "public, max-age=5"),
            (
                HeaderName::from_static("x-cache"),
                if fresh { "MISS" } else { "HIT" },
            ),
        ],
        bytes,
    )
        .into_response()
}

impl PublicCache {
    pub fn new(config: &AppConfig) -> Self {
        let enabled = config.cache_enabled;
        let max_mb = config.cache_max_mb.max(1);

        let max_bytes = max_mb.saturating_mul(1024 * 1024);

        Self {
            pages: Cache::builder()
                .max_capacity(max_bytes)
                .time_to_live(Duration::from_secs(60))
                .build(),

            search: Cache::builder()
                .max_capacity(SEARCH_MAX_ENTRIES)
                .time_to_live(Duration::from_secs(30))
                .build(),

            comment_gate: Cache::builder()
                .max_capacity(COMMENT_GATE_MAX_ENTRIES)
                .time_to_live(Duration::from_secs(15))
                .build(),

            enabled,
            max_mb,

            metrics: Arc::new(CacheMetrics::default()),
        }
    }

    /// Remove all cached public content.
    pub fn clear(&self) {
        self.pages.invalidate_all();
        self.search.invalidate_all();

        self.metrics.size_bytes.store(0, Ordering::Relaxed);
        self.metrics.clears.fetch_add(1, Ordering::Relaxed);
        self.metrics
            .last_clear_unix
            .store(now_unix(), Ordering::Relaxed);
    }

    /// Return cache statistics for the admin dashboard.
    pub async fn stats(&self) -> CacheStats {
        let entries = self.pages.entry_count() + self.search.entry_count();

        CacheStats {
            enabled: self.enabled,
            hits: self.metrics.hits.load(Ordering::Relaxed),
            misses: self.metrics.misses.load(Ordering::Relaxed),
            entries,
            size_bytes: self.metrics.size_bytes.load(Ordering::Relaxed),
            clears: self.metrics.clears.load(Ordering::Relaxed),
            last_clear_unix: self.metrics.last_clear_unix.load(Ordering::Relaxed),
        }
    }

    /// Raw lookup for the generic GET cache.
    pub async fn get_raw(&self, key: &str) -> Option<Bytes> {
        if !self.enabled {
            return None;
        }

        match self.pages.get(key).await {
            Some(bytes) => {
                self.metrics.hits.fetch_add(1, Ordering::Relaxed);
                Some(bytes)
            }
            None => {
                self.metrics.misses.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    /// Insert raw response bytes.
    pub async fn put_raw(&self, key: String, bytes: Bytes) {
        if !self.enabled {
            return;
        }

        self.metrics
            .size_bytes
            .fetch_add(bytes.len() as u64, Ordering::Relaxed);

        self.pages.insert(key, bytes).await;
    }

    /// Drop cached comment pages for one article.
    pub fn forget_comments(&self, slug: &str) {
        let prefix = format!("comments|{slug}|");

        let _ = self
            .pages
            .invalidate_entries_if(move |key, _| key.starts_with(&prefix));
    }

    /// Allow only one comment per client during the throttle period.
    pub async fn comment_allowed(&self, ip: &str) -> bool {
        if !self.enabled {
            return true;
        }

        self.comment_gate
            .entry(ip.to_string())
            .or_insert(())
            .await
            .is_fresh()
    }

    async fn load_json<T, Fut>(
        &self,
        cache: &Cache<String, Bytes>,
        key: String,
        load: Fut,
    ) -> Result<Response, sqlx::Error>
    where
        T: Serialize,
        Fut: Future<Output = Result<T, sqlx::Error>>,
    {
        if self.enabled {
            if let Some(bytes) = cache.get(&key).await {
                self.metrics.hits.fetch_add(1, Ordering::Relaxed);
                return Ok(reply(bytes, false));
            }
        }

        self.metrics.misses.fetch_add(1, Ordering::Relaxed);

        let value = load.await?;

        let bytes = serde_json::to_vec(&value)
            .map(Bytes::from)
            .map_err(|e| sqlx::Error::Decode(Box::new(e)))?;

        if self.enabled {
            self.metrics
                .size_bytes
                .fetch_add(bytes.len() as u64, Ordering::Relaxed);

            cache.insert(key, bytes.clone()).await;
        }

        Ok(reply(bytes, true))
    }

    /// Cache JSON in the main page cache.
    pub async fn json<T, Fut>(
        &self,
        key: String,
        load: Fut,
    ) -> Result<Response, sqlx::Error>
    where
        T: Serialize,
        Fut: Future<Output = Result<T, sqlx::Error>>,
    {
        self.load_json(&self.pages, key, load).await
    }

    /// Cache JSON in the shorter-lived search cache.
    pub async fn search_json<T, Fut>(
        &self,
        key: String,
        load: Fut,
    ) -> Result<Response, sqlx::Error>
    where
        T: Serialize,
        Fut: Future<Output = Result<T, sqlx::Error>>,
    {
        self.load_json(&self.search, key, load).await
    }

    /// Cache an optional result. Missing records are never cached.
    pub async fn json_opt<T, Fut>(
        &self,
        key: String,
        load: Fut,
    ) -> Result<Option<Response>, sqlx::Error>
    where
        T: Serialize,
        Fut: Future<Output = Result<Option<T>, sqlx::Error>>,
    {
        if self.enabled {
            if let Some(bytes) = self.pages.get(&key).await {
                self.metrics.hits.fetch_add(1, Ordering::Relaxed);
                return Ok(Some(reply(bytes, false)));
            }
        }

        self.metrics.misses.fetch_add(1, Ordering::Relaxed);

        let Some(value) = load.await? else {
            return Ok(None);
        };

        let bytes = serde_json::to_vec(&value)
            .map(Bytes::from)
            .map_err(|e| sqlx::Error::Decode(Box::new(e)))?;

        if self.enabled {
            self.metrics
                .size_bytes
                .fetch_add(bytes.len() as u64, Ordering::Relaxed);

            self.pages.insert(key, bytes.clone()).await;
        }

        Ok(Some(reply(bytes, true)))
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn max_mb(&self) -> u64 {
        self.max_mb
    }
}

/// Separate in-memory article view counter.
#[derive(Clone, Default)]
pub struct ViewCounter {
    pending: Arc<Mutex<HashMap<String, u32>>>,
    flushed: Arc<AtomicU64>,
}

impl ViewCounter {
    /// Record one article view.
    pub fn count_view(&self, slug: &str) {
        if slug.is_empty() {
            return;
        }

        let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());

        // Prevent unbounded memory growth from arbitrary slugs.
        if map.len() >= 10_000 && !map.contains_key(slug) {
            return;
        }

        *map.entry(slug.to_string()).or_insert(0) += 1;
    }

    /// Number of views waiting to be written.
    pub fn pending_total(&self) -> u64 {
        let map = self.pending.lock().unwrap_or_else(|e| e.into_inner());

        map.values().map(|v| *v as u64).sum()
    }

    /// Number of views processed by the background flusher.
    pub fn flushed_total(&self) -> u64 {
        self.flushed.load(Ordering::Relaxed)
    }

    fn take(&self) -> HashMap<String, u32> {
        let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *map)
    }

    fn add_flushed(&self, amount: u64) {
        self.flushed.fetch_add(amount, Ordering::Relaxed);
    }

    fn restore(&self, counts: HashMap<String, u32>) {
        let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());

        for (slug, count) in counts {
            let entry = map.entry(slug).or_insert(0);
            *entry = entry.saturating_add(count);
        }
    }
}

/// Flush buffered article views to MariaDB.
pub async fn flush_views(pool: &MySqlPool, counter: &ViewCounter) {
    let counts = counter.take();

    if counts.is_empty() {
        return;
    }

    let total: u64 = counts.values().map(|v| *v as u64).sum();

    // The current model function logs individual database errors.
    // It does not return a Result, so this counter represents
    // views submitted to the model's flusher.
    public_news::add_views(pool, &counts).await;

    counter.add_flushed(total);
}

/// Start the background article-view flusher.
pub fn spawn_view_flusher(
    pool: MySqlPool,
    counter: ViewCounter,
    every: Duration,
) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every.max(Duration::from_secs(1)));

        tick.tick().await;

        loop {
            tick.tick().await;
            flush_views(&pool, &counter).await;
        }
    });
}

/// Admin middleware: invalidate public cache after successful writes.
pub async fn invalidate_on_write(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let is_write = matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    );

    let response = next.run(req).await;

    if is_write
        && (response.status().is_success()
            || response.status().is_redirection())
    {
        state.cache.clear();
    }

    response
}

/// Backward-compatible name for existing admin routes.
pub async fn purge_on_admin_write(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    invalidate_on_write(State(state), req, next).await
}

/// Cache successful GET responses.
pub async fn cached_get(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    if req.method() != Method::GET || !state.cache.enabled() {
        return next.run(req).await;
    }

    let key = format!(
        "get|{}",
        req.uri()
            .path_and_query()
            .map(|p| p.as_str())
            .unwrap_or("/")
    );

    if key.len() > 200 {
        return next.run(req).await;
    }

    if let Some(bytes) = state.cache.get_raw(&key).await {
        return reply(bytes, false);
    }

    let response = next.run(req).await;

    if response.status() != StatusCode::OK {
        return response;
    }

    let (parts, body) = response.into_parts();

    match axum::body::to_bytes(body, 2 * 1024 * 1024).await {
        Ok(bytes) => {
            state.cache.put_raw(key, bytes.clone()).await;
            reply(bytes, true)
        }
        Err(_) => Response::from_parts(parts, axum::body::Body::empty()),
    }
}
