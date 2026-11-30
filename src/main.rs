mod ad_counter;
mod admin;
mod api;
mod cache;
mod config;
mod models;
mod security;
mod seed;
mod state;
mod invoice_pdf;

use axum::http::{
    header::{AUTHORIZATION, CONTENT_TYPE},
    HeaderValue,
    Method,
};

use std::time::Duration as StdDuration;

use sqlx::mysql::MySqlPoolOptions;

use tower_http::cors::CorsLayer;

use tower_sessions::{
    cookie::{time::Duration, SameSite},
    Expiry,
    SessionManagerLayer,
};

use tower_sessions_sqlx_store::MySqlStore;

use crate::config::AppConfig;
use crate::state::AppState;

#[tokio::main]
async fn main() {
    // --------------------------------------------------
    // Load configuration
    // --------------------------------------------------
    let config = AppConfig::load();

    // --------------------------------------------------
    // Database connection
    // Bounded connection pool with a 5-second timeout.
    // --------------------------------------------------
    println!("Connecting to MariaDB...");

    let pool = MySqlPoolOptions::new()
        .max_connections(config.db_max_connections)
        .acquire_timeout(StdDuration::from_secs(5))
        .connect(&config.database_url)
        .await
        .expect(
            "Failed to connect to MariaDB. Check that WAMP is running and DATABASE_URL is right.",
        );

    // --------------------------------------------------
    // Database migrations
    // --------------------------------------------------
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("Database migrations failed");

    // --------------------------------------------------
    // Seed initial data
    // --------------------------------------------------
    seed::run(&pool, &config)
        .await
        .expect("Seeding failed");

    // --------------------------------------------------
    // Public cache and counters
    // --------------------------------------------------

    // Configurable public API cache.
    let cache = cache::PublicCache::new(&config);

    // Article view counter.
    let views = cache::ViewCounter::default();

    // Background article-view flusher.
    cache::spawn_view_flusher(
        pool.clone(),
        views.clone(),
        StdDuration::from_secs(config.view_flush_secs),
    );

    // Advertisement impression counter.
    let ads = ad_counter::AdCounter::default();

    // Background advertisement counter flusher.
    ad_counter::spawn_flusher(
        pool.clone(),
        ads.clone(),
        StdDuration::from_secs(config.view_flush_secs),
    );

    println!(
        "Public API cache: {} (max {} MB), db pool {}, views flushed every {}s",
        if config.cache_enabled {
            "on"
        } else {
            "OFF"
        },
        config.cache_max_mb,
        config.db_max_connections,
        config.view_flush_secs,
    );

    // --------------------------------------------------
    // Application state
    // --------------------------------------------------
    let state = AppState {
        db_pool: pool.clone(),
        config: config.clone(),
        cache,
        views,
        ads,
    };

    // --------------------------------------------------
    // Admin sessions
    // Server-side sessions stored in MariaDB.
    // --------------------------------------------------
    let store = MySqlStore::new(pool.clone());

    store
        .migrate()
        .await
        .expect("Failed to create the sessions table");

    let session_layer = SessionManagerLayer::new(store)
        .with_name("admin_sid")
        .with_secure(config.cookie_secure)
        .with_http_only(true)
        .with_same_site(SameSite::Strict)
        .with_expiry(
            Expiry::OnInactivity(Duration::minutes(30)),
        );

    // --------------------------------------------------
    // Public API CORS
    // Restricted to the Vue frontend's origin.
    // --------------------------------------------------
    let origin: HeaderValue = config
        .frontend_origin
        .parse()
        .expect("FRONTEND_ORIGIN is not a valid origin");

    let cors = CorsLayer::new()
        .allow_origin(origin)

        // GET and POST are retained from the newer version.
        // PUT and DELETE are restored because the journalist
        // dashboard needs them to edit and delete articles.
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
        ])
        .allow_headers([
            CONTENT_TYPE,
            AUTHORIZATION,
        ]);

    // --------------------------------------------------
    // Public API server
    // --------------------------------------------------
    let api_app = api::routes::create_routes(state.clone())
        .layer(cors);

    // --------------------------------------------------
    // Admin dashboard server
    // No CORS. Uses server-side session cookies.
    // --------------------------------------------------
    let admin_app = admin::routes::create_routes(state.clone())
        .layer(session_layer);

    // --------------------------------------------------
    // API listener
    // --------------------------------------------------
    let api_listener = tokio::net::TcpListener::bind(
        &config.server_port,
    )
    .await
    .expect("bind API port");

    // --------------------------------------------------
    // Admin listener
    // --------------------------------------------------
    let admin_listener = tokio::net::TcpListener::bind(
        &config.admin_bind,
    )
    .await
    .expect("bind admin port");

    println!(
        "Public API   -> http://{}",
        config.server_port,
    );

    println!(
        "Admin panel  -> http://{}",
        config.admin_bind,
    );

    // --------------------------------------------------
    // Run both servers concurrently
    // --------------------------------------------------
    let api_server = async move {
        axum::serve(api_listener, api_app).await
    };

    let admin_server = async move {
        axum::serve(admin_listener, admin_app).await
    };

    tokio::try_join!(
        api_server,
        admin_server,
    )
    .unwrap();
}