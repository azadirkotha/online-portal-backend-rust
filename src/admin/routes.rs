use axum::{
    extract::DefaultBodyLimit,
    http::{header, HeaderValue},
    middleware::from_fn_with_state,
    routing::{get, post},
    Router,
};

use tower_http::{
    services::ServeDir,
    set_header::SetResponseHeaderLayer,
};

use super::brand;

use super::handlers::{
    account,
    ads,
    articles,
    auth,
    breaking_news,
    cache_admin,
    categories,
    dashboard,
    front_page,
    header_highlights,
    journalists,
    menus,
    roles,
    settings,
    sub_categories,
    tags,
    uploads,
    users,
};

use super::middleware::require_admin;

use crate::cache::{
    invalidate_on_write,
    purge_on_admin_write,
};

use crate::state::AppState;

// Scripts only from this origin. 'unsafe-inline' is allowed for STYLES only,
// because the rich-text editor and saved article HTML use inline style attributes.
// (<video> from our own /uploads is covered by default-src 'self'.)
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; \
frame-src 'self' blob: https://www.youtube-nocookie.com; \
object-src 'none'; frame-ancestors 'none'; form-action 'self'; base-uri 'none'";

pub fn create_routes(state: AppState) -> Router {
    let upload_dir = state.config.upload_dir.clone();
    // Request limit for one video upload: the allowed video size plus 1 MB for the multipart envelope.
    let video_body_limit = state.config.max_video_bytes as usize + 1024 * 1024;

    // Load the site name and logo from settings.
    // Used by the sidebar and sign-in page.
    brand::start(state.db_pool.clone());

    let protected = Router::new()
        .route("/", get(dashboard::index))
        .route("/logout", post(auth::logout))

        // --------------------------------------------------
        // Users
        // --------------------------------------------------
        .route("/users", get(users::list).post(users::create))
        .route("/users/new", get(users::new_form))
        .route("/users/:id/edit", get(users::edit_form))
        .route("/users/:id", post(users::update))
        .route("/users/:id/delete", post(users::delete))

        // --------------------------------------------------
        // Roles
        // --------------------------------------------------
        .route("/roles", get(roles::list).post(roles::create))
        .route("/roles/new", get(roles::new_form))
        .route("/roles/:id/edit", get(roles::edit_form))
        .route("/roles/:id", post(roles::update))
        .route("/roles/:id/delete", post(roles::delete))

        // --------------------------------------------------
        // Categories
        // --------------------------------------------------
        .route(
            "/categories",
            get(categories::list).post(categories::create),
        )
        .route("/categories/new", get(categories::new_form))
        .route("/categories/:id/edit", get(categories::edit_form))
        .route("/categories/:id", post(categories::update))
        .route("/categories/:id/delete", post(categories::delete))

        // --------------------------------------------------
        // Subcategories
        // --------------------------------------------------
        .route(
            "/sub-categories",
            get(sub_categories::list).post(sub_categories::create),
        )
        .route(
            "/sub-categories/new",
            get(sub_categories::new_form),
        )
        .route(
            "/sub-categories/:id/edit",
            get(sub_categories::edit_form),
        )
        .route(
            "/sub-categories/:id",
            post(sub_categories::update),
        )
        .route(
            "/sub-categories/:id/delete",
            post(sub_categories::delete),
        )

        // --------------------------------------------------
        // Tags
        // --------------------------------------------------
        .route("/tags", get(tags::list).post(tags::create))
        .route("/tags/new", get(tags::new_form))
        .route("/tags/:id/edit", get(tags::edit_form))
        .route("/tags/:id", post(tags::update))
        .route("/tags/:id/delete", post(tags::delete))

        // --------------------------------------------------
        // Articles (and videos) and review workflow
        // --------------------------------------------------
        .route(
            "/articles",
            get(articles::list).post(articles::create),
        )
        .route("/articles/new", get(articles::new_form))
        .route(
            "/articles/:id",
            get(articles::show).post(articles::update),
        )
        .route("/articles/:id/edit", get(articles::edit_form))
        .route("/articles/:id/submit", post(articles::submit))
        .route("/articles/:id/publish", post(articles::publish))
        .route(
            "/articles/:id/request-changes",
            post(articles::request_changes),
        )
        .route(
            "/articles/:id/unpublish",
            post(articles::unpublish),
        )
        .route("/articles/:id/delete", post(articles::delete))

        // --------------------------------------------------
        // Image uploads
        // Request limit: 6 MB.
        // Handler enforces 5 MB per image.
        // --------------------------------------------------
        .route(
            "/media/upload",
            post(uploads::upload_image)
                .layer(DefaultBodyLimit::max(6 * 1024 * 1024)),
        )

        // --------------------------------------------------
        // Video uploads
        // Request limit: VIDEO_MAX_MB (+1 MB envelope).
        // The handler streams to disk and enforces the same size.
        // --------------------------------------------------
        .route(
            "/media/upload-video",
            post(uploads::upload_video)
                .layer(DefaultBodyLimit::max(video_body_limit)),
        )

        // --------------------------------------------------
        // Front page
        // --------------------------------------------------
        .route(
            "/front-page",
            get(front_page::main_page).post(front_page::save_main),
        )
        .route(
            "/front-page/categories",
            get(front_page::categories_page)
                .post(front_page::save_categories),
        )
        .route(
            "/front-page/leads",
            get(front_page::leads_page)
                .post(front_page::save_leads),
        )
        .route(
            "/front-page/header",
            get(header_highlights::show)
                .post(header_highlights::save),
        )

        // --------------------------------------------------
        // Site menus
        // --------------------------------------------------
        .route("/menus", get(menus::index))
        .route(
            "/menus/items/:id/edit",
            get(menus::edit_form),
        )
        .route(
            "/menus/items/:id",
            post(menus::update),
        )
        .route(
            "/menus/items/:id/delete",
            post(menus::delete),
        )
        .route(
            "/menus/:location",
            get(menus::builder),
        )
        .route(
            "/menus/:location/order",
            post(menus::save_order),
        )
        .route(
            "/menus/:location/add-categories",
            post(menus::add_categories),
        )
        .route(
            "/menus/:location/add-sub-categories",
            post(menus::add_sub_categories),
        )
        .route(
            "/menus/:location/add-link",
            post(menus::add_link),
        )

        // --------------------------------------------------
        // Advertisements (with client billing, payments and invoices)
        // --------------------------------------------------
        .route(
            "/ads",
            get(ads::list).post(ads::create),
        )
        .route("/ads/new", get(ads::new_form))
        .route("/ads/placements", get(ads::placements))
        .route("/ads/:id/edit", get(ads::edit_form))
        // CHANGED: GET shows the billing page, POST saves the edited ad
        .route(
            "/ads/:id",
            get(ads::billing).post(ads::update),
        )
        .route("/ads/:id/delete", post(ads::delete))
        // NEW: payments and the invoice PDF
        .route("/ads/:id/payments", post(ads::add_payment))
        .route(
            "/ads/:id/payments/:pid/delete",
            post(ads::delete_payment),
        )
        .route("/ads/:id/invoice.pdf", get(ads::invoice))

        // --------------------------------------------------
        // Cache administration
        // Added in the newer version.
        // --------------------------------------------------
        .route("/cache", get(cache_admin::show))
        .route("/cache/clear", post(cache_admin::clear))

        // --------------------------------------------------
        // Site settings
        // --------------------------------------------------
        .route(
            "/settings",
            get(settings::show).post(settings::save),
        )

        // --------------------------------------------------
        // My account
        // Available to every signed-in dashboard user.
        // --------------------------------------------------
        .route(
            "/account",
            get(account::show).post(account::update),
        )
        .route(
            "/account/password",
            post(account::change_password),
        )

        // --------------------------------------------------
        // Journalists
        // Restored from the previous version.
        // --------------------------------------------------
        .route("/journalists", get(journalists::list))
        .route(
            "/journalists/:id",
            get(journalists::detail),
        )
        .route(
            "/journalists/:id/file/:kind",
            get(journalists::file),
        )
        .route(
            "/journalists/:id/approve",
            post(journalists::approve),
        )
        .route(
            "/journalists/:id/reject",
            post(journalists::reject),
        )
        .route(
            "/journalists/new",
            get(journalists::new_form)
                .post(journalists::create),
        )
        .route(
            "/journalists/:id/edit",
            get(journalists::edit_form)
                .post(journalists::update),
        )

        // --------------------------------------------------
        // Breaking news
        // Restored from the previous version.
        // --------------------------------------------------
        .route(
            "/breaking-news",
            get(breaking_news::list)
                .post(breaking_news::create),
        )
        .route(
            "/breaking-news/new",
            get(breaking_news::new_form),
        )
        .route(
            "/breaking-news/bulk",
            post(breaking_news::bulk),
        )
        .route(
            "/breaking-news/:id/edit",
            get(breaking_news::edit_form),
        )
        .route(
            "/breaking-news/:id",
            post(breaking_news::update),
        )
        .route(
            "/breaking-news/:id/delete",
            post(breaking_news::delete),
        )

        // --------------------------------------------------
        // Middleware
        // --------------------------------------------------
        .route_layer(from_fn_with_state(
            state.clone(),
            purge_on_admin_write,
        ))
        .route_layer(from_fn_with_state(
            state.clone(),
            require_admin,
        ));

    // NOTE: No CORS layer on purpose.
    // The admin dashboard is same-origin only.
    Router::new()
        .route(
            "/login",
            get(auth::login_page).post(auth::login_submit),
        )
        .merge(protected)

        // Static admin assets
        .nest_service(
            "/static",
            ServeDir::new("static/admin"),
        )

        // Uploaded images, videos and files
        .nest_service(
            "/uploads",
            ServeDir::new(upload_dir),
        )

        // Invalidate the public cache after successful changes.
        .layer(from_fn_with_state(
            state.clone(),
            invalidate_on_write,
        ))

        // Security headers
        .layer(
            SetResponseHeaderLayer::overriding(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(CSP),
            ),
        )
        .layer(
            SetResponseHeaderLayer::overriding(
                header::X_FRAME_OPTIONS,
                HeaderValue::from_static("DENY"),
            ),
        )
        .layer(
            SetResponseHeaderLayer::overriding(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        )
        .layer(
            SetResponseHeaderLayer::overriding(
                header::REFERRER_POLICY,
                HeaderValue::from_static("no-referrer"),
            ),
        )
        .layer(
            SetResponseHeaderLayer::overriding(
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-store"),
            ),
        )

        .with_state(state)
}