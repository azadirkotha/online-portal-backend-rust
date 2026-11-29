use axum::{
    extract::DefaultBodyLimit,
    http::{header, HeaderValue},
    middleware::from_fn_with_state,
    routing::{get, post},
    Router,
};

use tower_http::{
    compression::CompressionLayer,
    services::ServeDir,
    set_header::{SetResponseHeader, SetResponseHeaderLayer},
};

use crate::api::controllers;
use crate::api::controllers::portal;
use crate::cache::cached_get;
use crate::state::AppState;

pub fn create_routes(state: AppState) -> Router {
    let upload_dir = state.config.upload_dir.clone();

    // --------------------------------------------------
    // Uploaded images
    // Random filenames are never overwritten, so browsers
    // and CDNs may cache them for one year.
    // --------------------------------------------------
    let uploads = SetResponseHeader::if_not_present(
        ServeDir::new(upload_dir),
        header::CACHE_CONTROL,
        HeaderValue::from_static(
            "public, max-age=31536000, immutable",
        ),
    );

    // --------------------------------------------------
    // Authentication
    // Sign-in and profile responses belong to one person.
    // They must never be cached by browsers or CDNs.
    // --------------------------------------------------
    let auth = Router::new()
        .route(
            "/register",
            post(controllers::auth::register),
        )
        .route(
            "/login",
            post(controllers::auth::login),
        )
        .route(
            "/profile",
            get(controllers::auth::get_profile),
        )
        .layer(
            SetResponseHeaderLayer::overriding(
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-store"),
            ),
        );

    // --------------------------------------------------
    // Read-only endpoints
    // Cached by path + query.
    // --------------------------------------------------
    let cached = Router::new()
        .route(
            "/categories",
            get(controllers::taxonomy::list_categories),
        )
        .route(
            "/categories/:slug",
            get(controllers::taxonomy::get_category),
        )
        .route(
            "/tags",
            get(controllers::taxonomy::list_tags),
        )
        .route(
            "/tags/:slug",
            get(controllers::taxonomy::get_tag),
        )
        .route(
            "/menus",
            get(controllers::menus::all),
        )
        .route(
            "/menus/:location",
            get(controllers::menus::one),
        )
        .route(
            "/settings",
            get(controllers::settings::show),
        )
        .route_layer(
            from_fn_with_state(
                state.clone(),
                cached_get,
            ),
        );

    // --------------------------------------------------
    // API routes
    // --------------------------------------------------
    let api = Router::new()
        .nest("/auth", auth)

        // --------------------------------------------------
        // Public article endpoints
        // --------------------------------------------------
        .route(
            "/home",
            get(controllers::articles::home),
        )

        // Original slug-based article detail endpoint.
        .route(
            "/articles/:slug",
            get(controllers::articles::detail),
        )

        // New article view-count endpoint.
        .route(
            "/articles/:id/view",
            post(controllers::articles::count_view),
        )

        // Separate ID-based detail endpoint.
        // This avoids conflicting with the original slug route.
        .route(
            "/articles/id/:id",
            get(controllers::articles::detail),
        )

        // --------------------------------------------------
        // Comments
        // --------------------------------------------------
        .route(
            "/articles/:slug/comments",
            get(controllers::comments::list)
                .post(controllers::comments::create)
                .layer(
                    DefaultBodyLimit::max(16 * 1024),
                ),
        )

        // --------------------------------------------------
        // Category and tag article pages
        // --------------------------------------------------
        .route(
            "/categories/:slug/page",
            get(controllers::articles::category_page),
        )
        .route(
            "/tags/:slug/articles",
            get(controllers::articles::tag_articles),
        )

        // --------------------------------------------------
        // Breaking news
        // --------------------------------------------------
        .route(
            "/breaking-news",
            get(controllers::breaking_news::list),
        )

        // --------------------------------------------------
        // Search
        // --------------------------------------------------
        .route(
            "/search",
            get(controllers::articles::search),
        )
        .route(
            "/search/categories",
            get(controllers::articles::search_categories),
        )

        // --------------------------------------------------
        // Portal header and footer
        // --------------------------------------------------
        .route(
            "/header",
            get(controllers::portal::header),
        )
        .route(
            "/footer",
            get(portal::footer),
        )

        // --------------------------------------------------
        // Public cached endpoints
        // --------------------------------------------------
        .merge(cached)

        // --------------------------------------------------
        // Journalists
        // --------------------------------------------------

        // Journalist profile
        .route(
            "/journalist/me",
            get(controllers::journalist::me),
        )

        // Public journalist application
        .route(
            "/journalists/apply",
            post(controllers::journalist::apply)
                .layer(
                    DefaultBodyLimit::max(
                        16 * 1024 * 1024,
                    ),
                ),
        )

        // Journalist password
        .route(
            "/journalist/password",
            post(controllers::journalist::change_password),
        )

        // Journalist categories
        .route(
            "/journalist/categories",
            get(controllers::journalist::categories),
        )

        // Journalist articles
        .route(
            "/journalist/articles",
            get(controllers::journalist::list_articles)
                .post(controllers::journalist::create_article),
        )

        .route(
            "/journalist/articles/:id",
            get(controllers::journalist::get_article)
                .put(controllers::journalist::update_article)
                .delete(controllers::journalist::delete_article),
        )

        // Journalist image uploads
        .route(
            "/journalist/uploads",
            post(controllers::journalist::upload_image)
                .layer(
                    DefaultBodyLimit::max(
                        6 * 1024 * 1024,
                    ),
                ),
        )

        // --------------------------------------------------
        // Journalist administration
        // --------------------------------------------------
        .route(
            "/admin/journalist-applications",
            get(controllers::journalist::admin_list),
        )

        .route(
            "/admin/journalist-applications/:id",
            get(controllers::journalist::admin_detail),
        )

        .route(
            "/admin/journalist-applications/:id/files/:kind",
            get(controllers::journalist::admin_file),
        )

        .route(
            "/admin/journalist-applications/:id/approve",
            post(controllers::journalist::admin_approve),
        )

        .route(
            "/admin/journalist-applications/:id/reject",
            post(controllers::journalist::admin_reject),
        )

        // Journalist verification
        .route(
            "/journalists/verify",
            get(controllers::journalist::verify),
        )

        // --------------------------------------------------
        // Advertisements
        // Added in the newer version.
        // --------------------------------------------------
        .route(
            "/ads",
            get(controllers::ads::list),
        )

        .route(
            "/ads/impressions",
            post(controllers::ads::impressions),
        )

        .route(
            "/ads/:id/click",
            get(controllers::ads::click),
        );

    // --------------------------------------------------
    // Main application router
    // --------------------------------------------------
    Router::new()

        // Shareable article page
        .route(
            "/share/:slug",
            get(controllers::articles::share),
        )

        // API
        .nest("/api", api)

        // Uploaded images and files
        .nest_service("/uploads", uploads)

        // Compress JSON responses using supported encodings.
        .layer(CompressionLayer::new())

        // Security header
        .layer(
            SetResponseHeaderLayer::overriding(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        )

        .with_state(state)
}