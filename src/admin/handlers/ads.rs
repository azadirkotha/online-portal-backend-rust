use askama::Template;
use axum::{
    extract::{Path, State},
    response::{IntoResponse, Redirect, Response},
    Extension,
};
use axum_extra::extract::Form;
use serde::Deserialize;
use sqlx::MySqlPool;
use tower_sessions::Session;

use super::auth::CsrfOnly;
use crate::admin::csrf;
use crate::admin::helpers::{build_layout, flash, forbidden, internal_error, not_found, render};
use crate::admin::middleware::CurrentAdmin;
use crate::admin::views::Layout;
use crate::models::ad::{self, AdFields, KINDS, PAGES, SLOTS};
use crate::state::AppState;

// ---------- view models ----------

struct AdView {
    id: i32,
    title: String,
    kind_label: &'static str,
    image: String,
    has_link: bool,
    link: String,
    schedule: String,
    status: String,
    status_label: &'static str,
    placements: Vec<String>,
    impressions: i64,
    clicks: i64,
    ctr: String,
}

#[derive(Template)]
#[template(path = "admin/ads/list.html")]
struct ListTemplate {
    layout: Layout,
    ads: Vec<AdView>,
    can_write: bool,
}

struct SlotOption {
    key: &'static str,
    label: &'static str,
    kind: &'static str,
    checked: bool,
}

struct PageGroup {
    key: &'static str,
    title: &'static str,
    slots: Vec<SlotOption>,
}

struct KindOption {
    value: &'static str,
    label: &'static str,
    hint: &'static str,
    checked: bool,
}

#[derive(Template)]
#[template(path = "admin/ads/form.html")]
struct FormTemplate {
    layout: Layout,
    id: i32,
    is_edit: bool,
    v: AdFields,
    groups: Vec<PageGroup>,
    kinds: Vec<KindOption>,
}

struct PlacedAd {
    id: i32,
    title: String,
    status: String,
    status_label: &'static str,
}

struct SlotView {
    label: &'static str,
    kind_label: &'static str,
    ads: Vec<PlacedAd>,
}

struct PageView {
    title: &'static str,
    slots: Vec<SlotView>,
}

#[derive(Template)]
#[template(path = "admin/ads/placements.html")]
struct PlacementsTemplate {
    layout: Layout,
    pages: Vec<PageView>,
    can_write: bool,
}

fn slot_label(key: &str) -> String {
    match ad::slot(key) {
        Some(s) => format!("{} · {}", ad::page_title(s.page), s.label),
        None => key.to_string(),
    }
}

// ---------- list + placements overview ----------

pub async fn list(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    session: Session,
) -> Response {
    if !admin.has("ad:read") {
        return forbidden();
    }
    let rows = match ad::list(&state.db_pool).await {
        Ok(r) => r,
        Err(e) => return internal_error(e),
    };
    let mut by_ad = match ad::slots_by_ad(&state.db_pool).await {
        Ok(m) => m,
        Err(e) => return internal_error(e),
    };

    let ads = rows
        .into_iter()
        .map(|r| {
            let schedule = match (r.starts_on.is_empty(), r.ends_on.is_empty()) {
                (true, true) => "Always".to_string(),
                (false, true) => format!("From {}", r.starts_on),
                (true, false) => format!("Until {}", r.ends_on),
                (false, false) => format!("{} to {}", r.starts_on, r.ends_on),
            };
            let ctr = if r.impressions > 0 { format!("{:.2}%", r.clicks as f64 * 100.0 / r.impressions as f64) } else { "–".into() };
            AdView {
                id: r.id,
                kind_label: ad::kind_label(&r.kind),
                status_label: ad::status_label(&r.status),
                has_link: !r.link_url.is_empty(),
                placements: by_ad.remove(&r.id).unwrap_or_default().iter().map(|k| slot_label(k)).collect(),
                title: r.title,
                image: r.image,
                link: r.link_url,
                schedule,
                status: r.status,
                impressions: r.impressions,
                clicks: r.clicks,
                ctr,
            }
        })
        .collect();

    let layout = build_layout(&session, &admin).await;
    render(ListTemplate { layout, ads, can_write: admin.has("ad:write") })
}

pub async fn placements(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    session: Session,
) -> Response {
    if !admin.has("ad:read") {
        return forbidden();
    }
    let placed = match ad::placements(&state.db_pool).await {
        Ok(p) => p,
        Err(e) => return internal_error(e),
    };

    let pages = PAGES
        .iter()
        .map(|(page_key, page_title)| PageView {
            title: page_title,
            slots: SLOTS
                .iter()
                .filter(|s| s.page == *page_key)
                .map(|s| SlotView {
                    label: s.label,
                    kind_label: ad::kind_label(s.kind),
                    ads: placed
                        .iter()
                        .filter(|(k, ..)| k == s.key)
                        .map(|(_, id, title, status)| PlacedAd {
                            id: *id,
                            title: title.clone(),
                            status_label: ad::status_label(status),
                            status: status.clone(),
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect();

    let layout = build_layout(&session, &admin).await;
    render(PlacementsTemplate { layout, pages, can_write: admin.has("ad:write") })
}

// ---------- create / edit ----------

async fn form_page(session: &Session, admin: &CurrentAdmin, id: Option<i32>, v: AdFields, error: Option<String>) -> Response {
    let groups = PAGES
        .iter()
        .map(|(page_key, page_title)| PageGroup {
            key: page_key,
            title: page_title,
            slots: SLOTS
                .iter()
                .filter(|s| s.page == *page_key)
                .map(|s| SlotOption { key: s.key, label: s.label, kind: s.kind, checked: v.slots.iter().any(|k| k == s.key) })
                .collect(),
        })
        .collect();
    let kinds = KINDS
        .iter()
        .map(|(value, label)| KindOption { value, label, hint: ad::size_hint(value), checked: v.kind == *value })
        .collect();

    let mut layout = build_layout(session, admin).await;
    if error.is_some() {
        layout.flash = error;
    }
    render(FormTemplate { layout, id: id.unwrap_or(0), is_edit: id.is_some(), v, groups, kinds })
}

pub async fn new_form(Extension(admin): Extension<CurrentAdmin>, session: Session) -> Response {
    if !admin.has("ad:write") {
        return forbidden();
    }
    let v = AdFields { kind: "banner".into(), new_tab: true, is_active: true, ..Default::default() };
    form_page(&session, &admin, None, v, None).await
}

#[derive(Deserialize)]
pub struct AdForm {
    csrf_token: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    image: String,
    #[serde(default)]
    link_url: String,
    #[serde(default)]
    starts_on: String,
    #[serde(default)]
    ends_on: String,
    new_tab: Option<String>,
    is_active: Option<String>,
    #[serde(default)]
    slots: Vec<String>,
}

impl AdForm {
    fn fields(&self) -> AdFields {
        AdFields {
            title: self.title.clone(),
            kind: self.kind.trim().to_string(),
            image: self.image.trim().to_string(),
            link_url: self.link_url.trim().to_string(),
            new_tab: self.new_tab.is_some(),
            starts_on: self.starts_on.trim().to_string(),
            ends_on: self.ends_on.trim().to_string(),
            is_active: self.is_active.is_some(),
            slots: self.slots.clone(),
        }
    }
}

pub async fn create(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    session: Session,
    Form(f): Form<AdForm>,
) -> Response {
    if !admin.has("ad:write") || !csrf::verify(&session, &f.csrf_token).await {
        return forbidden();
    }
    let v = f.fields();
    match v.parse() {
        Err(msg) => form_page(&session, &admin, None, v, Some(msg.into())).await,
        Ok(parsed) => match ad::create(&state.db_pool, &parsed).await {
            Ok(_) => {
                flash(&session, "Ad created.").await;
                Redirect::to("/ads").into_response()
            }
            Err(e) => internal_error(e),
        },
    }
}

pub async fn edit_form(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    session: Session,
    Path(id): Path<i32>,
) -> Response {
    if !admin.has("ad:write") {
        return forbidden();
    }
    match ad::find(&state.db_pool, id).await {
        Ok(Some(v)) => form_page(&session, &admin, Some(id), v, None).await,
        Ok(None) => not_found(),
        Err(e) => internal_error(e),
    }
}

pub async fn update(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    session: Session,
    Path(id): Path<i32>,
    Form(f): Form<AdForm>,
) -> Response {
    if !admin.has("ad:write") || !csrf::verify(&session, &f.csrf_token).await {
        return forbidden();
    }
    if !exists(&state.db_pool, id).await {
        return not_found();
    }
    let v = f.fields();
    match v.parse() {
        Err(msg) => form_page(&session, &admin, Some(id), v, Some(msg.into())).await,
        Ok(parsed) => match ad::update(&state.db_pool, id, &parsed).await {
            Ok(()) => {
                flash(&session, "Ad saved.").await;
                Redirect::to("/ads").into_response()
            }
            Err(e) => internal_error(e),
        },
    }
}

async fn exists(pool: &MySqlPool, id: i32) -> bool {
    matches!(ad::find(pool, id).await, Ok(Some(_)))
}

pub async fn delete(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    session: Session,
    Path(id): Path<i32>,
    Form(f): Form<CsrfOnly>,
) -> Response {
    if !admin.has("ad:write") || !csrf::verify(&session, &f.csrf_token).await {
        return forbidden();
    }
    match ad::delete(&state.db_pool, id).await {
        Ok(0) => not_found(),
        Ok(_) => {
            flash(&session, "Ad deleted.").await;
            Redirect::to("/ads").into_response()
        }
        Err(e) => internal_error(e),
    }
}
