use askama::Template;
use axum::{
    extract::{Path, Query, State},
    http::header,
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
use crate::invoice_pdf::{self, Invoice, InvoiceLine, InvoicePayment, Logo};
use crate::models::ad::{self, AdFields, BILLING, KINDS, PAGES, SLOTS};
use crate::models::ad_billing::{self, AdFilter, AdRow, PageItem, PaymentFields, PAY_FILTERS, PER_PAGE, STATUS_FILTERS};
use crate::models::site_settings;
use crate::state::AppState;

// ---------- small helpers ----------

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string())
}

/// Address of the public site/API, used in the snippet the client pastes.
/// Replace with the same base URL you already pass to `ad::public_slots` if you keep it in your config.
fn public_base() -> String {
    env_or("PUBLIC_API_BASE", "https://YOUR-SITE.example").trim_end_matches('/').to_string()
}

fn slot_label(key: &str) -> String {
    match ad::slot(key) {
        Some(s) => format!("{} · {}", ad::page_title(s.page), s.label),
        None => key.to_string(),
    }
}

fn env_opt(key: &str) -> Option<String> {
    std::env::var(key).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// "/uploads/2026/10/a.png" -> the file inside the upload folder. Nothing outside it is ever read.
fn upload_file_path(upload_dir: &std::path::Path, url_path: &str) -> Option<std::path::PathBuf> {
    let rest = url_path.strip_prefix("/uploads/")?;
    if rest.contains('\\') || rest.split('/').any(|p| p.is_empty() || p == "." || p == "..") {
        return None;
    }
    Some(upload_dir.join(rest))
}

/// The picture as RGB pixels (transparent areas turned white), shrunk to at most 480 x 120 pixels.
/// Needs the `image` crate with the png, jpeg, webp and gif features.
fn load_logo(file: &std::path::Path) -> Option<Logo> {
    let bytes = std::fs::read(file).ok()?;
    if bytes.len() > 6 * 1024 * 1024 {
        return None;
    }
    let img = image::load_from_memory(&bytes).ok()?;
    let img = if img.width() > 480 || img.height() > 120 { img.thumbnail(480, 120) } else { img };
    let img = img.to_rgba8();
    let (width, height) = img.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for p in img.pixels() {
        let [r, g, b, a] = p.0;
        let a = a as u32;
        for c in [r, g, b] {
            rgb.push(((c as u32 * a + 255 * (255 - a)) / 255) as u8);
        }
    }
    Some(Logo { width, height, rgb })
}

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
    has_client: bool,
    client_main: String,
    client_sub: String,
    billing_label: &'static str,
    cost: String,
    paid: String,
    due: String,
    has_due: bool,
    pay_status: String,
    pay_label: &'static str,
}

fn ad_view(r: AdRow, placements: Vec<String>) -> AdView {
    let (client_main, client_sub) = if r.company_name.is_empty() {
        (r.client_name.clone(), String::new())
    } else {
        (r.company_name.clone(), r.client_name.clone())
    };
    let has_client = !client_main.is_empty();
    let schedule = ad_billing::schedule_text(&r.starts_on, &r.ends_on);
    let ctr = ad_billing::ctr_text(r.impressions, r.clicks);
    let kind_label = ad::kind_label(&r.kind);
    let status_label = ad::status_label(&r.status);
    let billing_label = ad::billing_label(&r.billing_type);
    let pay_label = ad_billing::pay_label(&r.pay_status);
    AdView {
        id: r.id,
        kind_label,
        status_label,
        has_link: !r.link_url.is_empty(),
        placements,
        has_client,
        client_main,
        client_sub,
        billing_label,
        cost: ad_billing::fmt_money(r.cost_minor),
        paid: ad_billing::fmt_money(r.paid_minor),
        due: ad_billing::fmt_money(r.due_minor),
        has_due: r.due_minor > 0,
        pay_label,
        title: r.title,
        image: r.image,
        link: r.link_url,
        schedule,
        status: r.status,
        impressions: r.impressions,
        clicks: r.clicks,
        ctr,
        pay_status: r.pay_status,
    }
}

struct FilterOpt {
    value: &'static str,
    label: &'static str,
    selected: bool,
}

struct PagerItem {
    label: String,
    href: String,
    current: bool,
    gap: bool,
}

struct TotalsView {
    total: i64,
    cost: String,
    paid: String,
    due: String,
}

#[derive(Template)]
#[template(path = "admin/ads/list.html")]
struct ListTemplate {
    layout: Layout,
    ads: Vec<AdView>,
    can_write: bool,
    filter: AdFilter,
    filtered: bool,
    status_opts: Vec<FilterOpt>,
    pay_opts: Vec<FilterOpt>,
    totals: TotalsView,
    currency: String,
    page: i64,
    pages: i64,
    first: i64,
    last: i64,
    pager: Vec<PagerItem>,
    prev: Option<String>,
    next: Option<String>,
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

struct BillingOption {
    value: &'static str,
    label: &'static str,
    hint: &'static str,
    rate_label: &'static str,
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
    billing: Vec<BillingOption>,
    currency: String,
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

struct BillView {
    id: i32,
    title: String,
    kind_label: &'static str,
    status: String,
    status_label: &'static str,
    schedule: String,
    client_name: String,
    company_name: String,
    phone: String,
    email: String,
    address: String,
    has_client: bool,
    billing_label: &'static str,
    billed: bool,
    rate: String,
    usage: String,
    impressions: String,
    clicks: String,
    ctr: String,
    cost: String,
    paid: String,
    due: String,
    pay_status: String,
    pay_label: &'static str,
}

struct PaymentView {
    id: i32,
    date: String,
    method: String,
    note: String,
    amount: String,
}

struct Tracking {
    snippet: String,
    json_url: String,
    live_url: String,
}

#[derive(Template)]
#[template(path = "admin/ads/billing.html")]
struct BillingTemplate {
    layout: Layout,
    ad: BillView,
    payments: Vec<PaymentView>,
    tracking: Option<Tracking>,
    currency: String,
    can_write: bool,
}

// ---------- list (filters + pagination) + placements overview ----------

#[derive(Deserialize, Default)]
pub struct ListParams {
    #[serde(default)]
    status: String,
    #[serde(default)]
    pay: String,
    #[serde(default)]
    q: String,
    #[serde(default)]
    page: String,
}

pub async fn list(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    session: Session,
    Query(params): Query<ListParams>,
) -> Response {
    if !admin.has("ad:read") {
        return forbidden();
    }
    let filter = AdFilter::new(&params.status, &params.pay, &params.q);
    let wanted = params.page.trim().parse::<i64>().unwrap_or(1);

    let listing = match ad_billing::list_page(&state.db_pool, &filter, wanted, PER_PAGE).await {
        Ok(l) => l,
        Err(e) => return internal_error(e),
    };
    let mut by_ad = match ad::slots_by_ad(&state.db_pool).await {
        Ok(m) => m,
        Err(e) => return internal_error(e),
    };

    let total = listing.totals.total;
    let first = if listing.rows.is_empty() { 0 } else { (listing.page - 1) * PER_PAGE + 1 };
    let last = if listing.rows.is_empty() { 0 } else { first + listing.rows.len() as i64 - 1 };

    let ads = listing
        .rows
        .into_iter()
        .map(|r| {
            let placements = by_ad.remove(&r.id).unwrap_or_default().iter().map(|k| slot_label(k)).collect();
            ad_view(r, placements)
        })
        .collect();

    let pager = ad_billing::page_items(listing.page, listing.pages)
        .into_iter()
        .map(|item| match item {
            PageItem::Gap => PagerItem { label: String::new(), href: String::new(), current: false, gap: true },
            PageItem::Page(n) => PagerItem { label: n.to_string(), href: ad_billing::list_href(&filter, n), current: n == listing.page, gap: false },
        })
        .collect();
    let prev = (listing.page > 1).then(|| ad_billing::list_href(&filter, listing.page - 1));
    let next = (listing.page < listing.pages).then(|| ad_billing::list_href(&filter, listing.page + 1));

    let status_opts = STATUS_FILTERS.iter().map(|(v, l)| FilterOpt { value: v, label: l, selected: filter.status == *v }).collect();
    let pay_opts = PAY_FILTERS.iter().map(|(v, l)| FilterOpt { value: v, label: l, selected: filter.pay == *v }).collect();

    let layout = build_layout(&session, &admin).await;
    render(ListTemplate {
        layout,
        ads,
        can_write: admin.has("ad:write"),
        filtered: filter.is_active(),
        filter,
        status_opts,
        pay_opts,
        totals: TotalsView {
            total,
            cost: ad_billing::fmt_money(listing.totals.cost_minor),
            paid: ad_billing::fmt_money(listing.totals.paid_minor),
            due: ad_billing::fmt_money(listing.totals.due_minor),
        },
        currency: ad_billing::currency(),
        page: listing.page,
        pages: listing.pages,
        first,
        last,
        pager,
        prev,
        next,
    })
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
    let billing = BILLING
        .iter()
        .map(|b| BillingOption { value: b.key, label: b.label, hint: b.hint, rate_label: b.rate_label, checked: v.billing_type == b.key })
        .collect();

    let mut layout = build_layout(session, admin).await;
    if error.is_some() {
        layout.flash = error;
    }
    render(FormTemplate { layout, id: id.unwrap_or(0), is_edit: id.is_some(), v, groups, kinds, billing, currency: ad_billing::currency() })
}

pub async fn new_form(Extension(admin): Extension<CurrentAdmin>, session: Session) -> Response {
    if !admin.has("ad:write") {
        return forbidden();
    }
    let v = AdFields { kind: "banner".into(), billing_type: "none".into(), new_tab: true, is_active: true, ..Default::default() };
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
    #[serde(default)]
    client_name: String,
    #[serde(default)]
    company_name: String,
    #[serde(default)]
    client_phone: String,
    #[serde(default)]
    client_email: String,
    #[serde(default)]
    client_address: String,
    #[serde(default)]
    billing_type: String,
    #[serde(default)]
    rate: String,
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
            client_name: self.client_name.clone(),
            company_name: self.company_name.clone(),
            client_phone: self.client_phone.clone(),
            client_email: self.client_email.trim().to_string(),
            client_address: self.client_address.clone(),
            billing_type: self.billing_type.trim().to_string(),
            rate: self.rate.trim().to_string(),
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

// ---------- billing page, payments, invoice ----------

fn bill_view(r: &AdRow) -> BillView {
    BillView {
        id: r.id,
        title: r.title.clone(),
        kind_label: ad::kind_label(&r.kind),
        status: r.status.clone(),
        status_label: ad::status_label(&r.status),
        schedule: ad_billing::schedule_text(&r.starts_on, &r.ends_on),
        client_name: r.client_name.clone(),
        company_name: r.company_name.clone(),
        phone: r.client_phone.clone(),
        email: r.client_email.clone(),
        address: r.client_address.clone(),
        has_client: !(r.client_name.is_empty() && r.company_name.is_empty() && r.client_phone.is_empty() && r.client_email.is_empty() && r.client_address.is_empty()),
        billing_label: ad::billing_label(&r.billing_type),
        billed: r.billing_type != "none",
        rate: ad_billing::fmt_money(r.rate_minor),
        usage: ad_billing::usage_note(r),
        impressions: ad_billing::group_int(r.impressions),
        clicks: ad_billing::group_int(r.clicks),
        ctr: ad_billing::ctr_text(r.impressions, r.clicks),
        cost: ad_billing::fmt_money(r.cost_minor),
        paid: ad_billing::fmt_money(r.paid_minor),
        due: ad_billing::fmt_money(r.due_minor),
        pay_status: r.pay_status.clone(),
        pay_label: ad_billing::pay_label(&r.pay_status),
    }
}

pub async fn billing(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    session: Session,
    Path(id): Path<i32>,
) -> Response {
    if !admin.has("ad:read") {
        return forbidden();
    }
    let row = match ad_billing::get(&state.db_pool, id).await {
        Ok(Some(r)) => r,
        Ok(None) => return not_found(),
        Err(e) => return internal_error(e),
    };
    let payments = match ad_billing::payments(&state.db_pool, id).await {
        Ok(p) => p,
        Err(e) => return internal_error(e),
    };

    let base = public_base();
    let tracking = row.track_token.as_ref().map(|t| Tracking {
        snippet: format!("<div data-ad-stats=\"{t}\"></div>\n<script async src=\"{base}/api/ads/widget.js\"></script>"),
        json_url: format!("{base}/api/ads/report/{t}"),
        live_url: format!("{base}/api/ads/live/{t}"),
    });

    let payments = payments
        .into_iter()
        .map(|p| PaymentView { id: p.id, date: p.paid_on, method: p.method, note: p.note, amount: ad_billing::fmt_money(p.amount_minor) })
        .collect();

    let layout = build_layout(&session, &admin).await;
    render(BillingTemplate {
        layout,
        ad: bill_view(&row),
        payments,
        tracking,
        currency: ad_billing::currency(),
        can_write: admin.has("ad:write"),
    })
}

#[derive(Deserialize)]
pub struct PaymentForm {
    csrf_token: String,
    #[serde(default)]
    amount: String,
    #[serde(default)]
    paid_on: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    note: String,
}

pub async fn add_payment(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    session: Session,
    Path(id): Path<i32>,
    Form(f): Form<PaymentForm>,
) -> Response {
    if !admin.has("ad:write") || !csrf::verify(&session, &f.csrf_token).await {
        return forbidden();
    }
    if !exists(&state.db_pool, id).await {
        return not_found();
    }
    let fields = PaymentFields { amount: f.amount, paid_on: f.paid_on, method: f.method, note: f.note };
    match fields.parse() {
        Err(msg) => flash(&session, msg).await,
        Ok(p) => match ad_billing::add_payment(&state.db_pool, id, &p).await {
            Ok(()) => flash(&session, "Payment recorded.").await,
            Err(e) => return internal_error(e),
        },
    }
    Redirect::to(&format!("/ads/{id}")).into_response()
}

pub async fn delete_payment(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    session: Session,
    Path((id, payment_id)): Path<(i32, i32)>,
    Form(f): Form<CsrfOnly>,
) -> Response {
    if !admin.has("ad:write") || !csrf::verify(&session, &f.csrf_token).await {
        return forbidden();
    }
    match ad_billing::delete_payment(&state.db_pool, id, payment_id).await {
        Ok(0) => return not_found(),
        Ok(_) => flash(&session, "Payment removed.").await,
        Err(e) => return internal_error(e),
    }
    Redirect::to(&format!("/ads/{id}")).into_response()
}

/// How many payments are listed on the one-page invoice.
const INVOICE_MAX_PAYMENTS: usize = 10;

pub async fn invoice(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    Path(id): Path<i32>,
) -> Response {
    if !admin.has("ad:read") {
        return forbidden();
    }
    let row = match ad_billing::get(&state.db_pool, id).await {
        Ok(Some(r)) => r,
        Ok(None) => return not_found(),
        Err(e) => return internal_error(e),
    };
    let payments = match ad_billing::payments(&state.db_pool, id).await {
        Ok(p) => p,
        Err(e) => return internal_error(e),
    };
    let today = match ad_billing::today(&state.db_pool).await {
        Ok(d) => d,
        Err(e) => return internal_error(e),
    };

    let currency = ad_billing::currency();
    let period = ad_billing::schedule_text(&row.starts_on, &row.ends_on);
    let (qty, rate) = ad_billing::qty_and_rate(&row);

    // everything about the issuer comes from the portal settings (site_settings table)
    let settings = match site_settings::load(&state.db_pool).await {
        Ok(s) => s,
        Err(e) => return internal_error(e),
    };
    let setting = |key: &str| settings.get(key).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());

    // logo_wordmark is a picture of the portal name; it replaces the text name when it can be read
    let logo = match setting("logo_wordmark").and_then(|p| upload_file_path(std::path::Path::new(&state.config.upload_dir), &p)) {
        Some(file) => tokio::task::spawn_blocking(move || load_logo(&file)).await.ok().flatten(),
        None => None,
    };
    // text name, used when there is no picture. The PDF can only print Latin letters, so
    // INVOICE_COMPANY_NAME (in .env) wins over the portal name if you set it.
    let issuer_name = env_opt("INVOICE_COMPANY_NAME").or_else(|| setting("site_name")).unwrap_or_else(|| "Your Company Name".to_string());

    // address, phone and email: from the settings, with the INVOICE_COMPANY_* values as fallback
    let mut issuer_lines: Vec<String> = Vec::new();
    match setting("office_address") {
        Some(a) => issuer_lines.extend(a.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty())),
        None => issuer_lines.extend(env_or("INVOICE_COMPANY_ADDRESS", "").split('|').map(|s| s.trim().to_string()).filter(|s| !s.is_empty())),
    }
    if let Some(phone) = setting("contact_phone").or_else(|| env_opt("INVOICE_COMPANY_PHONE")) {
        issuer_lines.push(phone);
    }
    if let Some(email) = setting("ads_email").or_else(|| setting("contact_email")).or_else(|| env_opt("INVOICE_COMPANY_EMAIL")) {
        issuer_lines.push(email);
    }

    let mut bill_to: Vec<String> = Vec::new();
    for s in [&row.client_name, &row.company_name] {
        if !s.is_empty() {
            bill_to.push(s.clone());
        }
    }
    bill_to.extend(row.client_address.lines().map(|l| l.to_string()));
    for s in [&row.client_phone, &row.client_email] {
        if !s.is_empty() {
            bill_to.push(s.clone());
        }
    }
    if bill_to.is_empty() {
        bill_to.push("(no client details)".to_string());
    }

    let status_text = match row.pay_status.as_str() {
        "paid" => "PAID IN FULL",
        "partial" => "PART PAID",
        "unpaid" => "BALANCE DUE",
        _ => "NO CHARGE",
    };

    let earlier = payments.len().saturating_sub(INVOICE_MAX_PAYMENTS);
    let listed: Vec<InvoicePayment> = payments
        .iter()
        .skip(earlier)
        .map(|p| InvoicePayment { date: p.paid_on.clone(), method: p.method.clone(), note: p.note.clone(), amount: ad_billing::fmt_money(p.amount_minor) })
        .collect();

    let number = format!("INV-{:05}", row.id);
    let inv = Invoice {
        number: number.clone(),
        issued_on: today,
        currency,
        issuer_name,
        logo,
        issuer_lines,
        bill_to,
        period: period.clone(),
        impressions: ad_billing::group_int(row.impressions),
        clicks: ad_billing::group_int(row.clicks),
        ctr: ad_billing::ctr_text(row.impressions, row.clicks),
        line: InvoiceLine {
            description: format!("{} ({}, {})", row.title, ad::kind_label(&row.kind), period),
            qty,
            rate,
            amount: ad_billing::fmt_money(row.cost_minor),
        },
        total: ad_billing::fmt_money(row.cost_minor),
        paid: ad_billing::fmt_money(row.paid_minor),
        due: ad_billing::fmt_money(row.due_minor),
        status_text: status_text.to_string(),
        payments: listed,
        earlier_payments: earlier,
    };

    let pdf = invoice_pdf::render(&inv);
    (
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"invoice-{number}.pdf\"")),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        pdf,
    )
        .into_response()
}