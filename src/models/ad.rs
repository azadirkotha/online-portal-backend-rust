use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use serde::Serialize;
use sqlx::{MySql, MySqlPool, Transaction};

use super::ad_billing::{max_rate_minor, money_input, parse_money, STATUS_SQL};
use super::profile::{clean_line, valid_http_url, valid_upload_path};

// ======================= where ads can appear =======================

pub struct SlotDef {
    pub key: &'static str,
    pub page: &'static str,
    pub kind: &'static str,
    pub label: &'static str,
}

/// "site" is not a real page: it holds the places that are shown on every page (the popup).
pub const PAGES: [(&str, &str); 5] = [
    ("home", "Front page"),
    ("category", "Category page"),
    ("tag", "Tag page"),
    ("article", "News details page"),
    ("site", "Whole site"),
];

pub const KINDS: [(&str, &str); 3] = [
    ("banner", "Banner (wide strip)"),
    ("box", "Box (rectangle)"),
    ("popup", "Popup (opens over the page)"),
];

/// Front page: 2 boxes + 3 banners. Category page: 1 banner. Tag page: 1 banner.
/// News details page: 2 banners + 3 boxes. Whole site: 1 popup.
/// To add a place, add a line here (and change the array length).
pub const SLOTS: [SlotDef; 13] = [
    SlotDef { key: "home_banner_1", page: "home", kind: "banner", label: "Banner 1" },
    SlotDef { key: "home_banner_2", page: "home", kind: "banner", label: "Banner 2" },
    SlotDef { key: "home_banner_3", page: "home", kind: "banner", label: "Banner 3" },
    SlotDef { key: "home_box_1", page: "home", kind: "box", label: "Box 1" },
    SlotDef { key: "home_box_2", page: "home", kind: "box", label: "Box 2" },
    SlotDef { key: "category_banner_1", page: "category", kind: "banner", label: "Banner 1" },
    SlotDef { key: "tag_banner_1", page: "tag", kind: "banner", label: "Banner 1" },
    SlotDef { key: "article_banner_1", page: "article", kind: "banner", label: "Banner 1" },
    SlotDef { key: "article_banner_2", page: "article", kind: "banner", label: "Banner 2" },
    SlotDef { key: "article_box_1", page: "article", kind: "box", label: "Box 1" },
    SlotDef { key: "article_box_2", page: "article", kind: "box", label: "Box 2" },
    SlotDef { key: "article_box_3", page: "article", kind: "box", label: "Box 3" },
    SlotDef { key: "site_popup", page: "site", kind: "popup", label: "Popup" },
];

pub fn slot(key: &str) -> Option<&'static SlotDef> {
    SLOTS.iter().find(|s| s.key == key)
}

pub fn page_title(key: &str) -> &'static str {
    PAGES.iter().find(|(k, _)| *k == key).map(|(_, t)| *t).unwrap_or("")
}

pub fn kind_label(kind: &str) -> &'static str {
    KINDS.iter().find(|(k, _)| *k == kind).map(|(_, l)| *l).unwrap_or("")
}

/// Suggested picture size, shown in the form. Adjust to your real layout.
pub fn size_hint(kind: &str) -> &'static str {
    match kind {
        "banner" => "A wide strip, for example 970 x 90 px (or 728 x 90 px).",
        "popup" => "A picture of about 600 x 500 px. It opens over the page once per visitor, so keep the file small.",
        _ => "A rectangle, for example 300 x 250 px.",
    }
}

pub fn status_label(status: &str) -> &'static str {
    match status {
        "live" => "Live",
        "scheduled" => "Scheduled",
        "expired" => "Expired",
        _ => "Paused",
    }
}

// ======================= how an ad is billed =======================

pub struct BillingDef {
    pub key: &'static str,
    pub label: &'static str,
    /// label of the rate field in the form
    pub rate_label: &'static str,
    pub hint: &'static str,
}

/// The cost itself is calculated in SQL (see COST_SQL in ad_billing.rs); keep the keys in sync.
pub const BILLING: [BillingDef; 6] = [
    BillingDef { key: "none", label: "No charge", rate_label: "", hint: "House ad or free of charge. Nothing is billed." },
    BillingDef { key: "flat", label: "Fixed price", rate_label: "Price for the whole campaign", hint: "One agreed amount, whatever the traffic." },
    BillingDef { key: "daily", label: "Per day", rate_label: "Price per day", hint: "Charged for every day from the first day to the last day (or today, if it still runs)." },
    BillingDef { key: "hourly", label: "Per hour", rate_label: "Price per hour", hint: "Charged for every full hour from the first day to the end of the last day (or now)." },
    BillingDef { key: "cpc", label: "Per click (CPC)", rate_label: "Price per click", hint: "Charged for every click that is counted." },
    BillingDef { key: "cpm", label: "Per 1,000 views (CPM)", rate_label: "Price per 1,000 views", hint: "Charged for every 1,000 times the ad is shown." },
];

pub fn billing_def(key: &str) -> Option<&'static BillingDef> {
    BILLING.iter().find(|b| b.key == key)
}

pub fn billing_label(key: &str) -> &'static str {
    billing_def(key).map(|b| b.label).unwrap_or("")
}

/// Where a click may go: a page on this site or an http(s) address. (Never javascript:, data:, mailto:...)
pub fn valid_ad_link(url: &str) -> bool {
    let u = url.trim();
    let site_path = u.starts_with('/')
        && !u.starts_with("//")
        && !u.starts_with("/\\")
        && u.len() <= 500
        && !u.chars().any(|c| c.is_whitespace() || c.is_control());
    site_path || valid_http_url(u)
}

fn valid_email(e: &str) -> bool {
    if e.len() > 160 || e.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((local, domain)) = e.split_once('@') else { return false };
    !local.is_empty() && !domain.contains('@') && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.')
}

/// Trim every line, drop empty lines, keep the line breaks.
fn clean_block(s: &str) -> String {
    s.lines().map(clean_line).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

// ======================= the form =======================

/// As typed in the form (also used to show it again after an error).
#[derive(Debug, Clone, Default)]
pub struct AdFields {
    pub title: String,
    pub kind: String,
    pub image: String,
    pub link_url: String,
    pub new_tab: bool,
    pub starts_on: String,
    pub ends_on: String,
    pub is_active: bool,
    pub slots: Vec<String>,
    // client
    pub client_name: String,
    pub company_name: String,
    pub client_phone: String,
    pub client_email: String,
    pub client_address: String,
    // billing
    pub billing_type: String,
    /// the rate as typed, e.g. "2.50"
    pub rate: String,
}

#[derive(Debug, Clone)]
pub struct AdParsed {
    pub title: String,
    pub kind: String,
    pub image: String,
    pub link_url: String,
    pub new_tab: bool,
    pub starts_on: Option<String>,
    pub ends_on: Option<String>,
    pub is_active: bool,
    pub slots: Vec<String>,
    pub client_name: String,
    pub company_name: String,
    pub client_phone: String,
    pub client_email: String,
    pub client_address: String,
    pub billing_type: String,
    pub rate_minor: i64,
}

fn parse_date(s: &str, msg: &'static str) -> Result<Option<NaiveDate>, &'static str> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map(Some).map_err(|_| msg)
}

impl AdFields {
    pub fn parse(&self) -> Result<AdParsed, &'static str> {
        let title = clean_line(&self.title);
        if title.is_empty() || title.chars().count() > 120 {
            return Err("Give the ad a name (max 120 characters).");
        }
        let kind = self.kind.trim().to_string();
        if !KINDS.iter().any(|(k, _)| *k == kind) {
            return Err("Choose whether this is a banner, a box or a popup.");
        }
        let image = self.image.trim().to_string();
        if image.is_empty() || !valid_upload_path(&image) {
            return Err("Upload the ad picture.");
        }
        let link_url = self.link_url.trim().to_string();
        if !link_url.is_empty() && !valid_ad_link(&link_url) {
            return Err("The link must be a full address starting with https:// (or a page on this site starting with /).");
        }
        let start = parse_date(&self.starts_on, "The start date is not a valid date.")?;
        let end = parse_date(&self.ends_on, "The end date is not a valid date.")?;
        if let (Some(s), Some(e)) = (start, end) {
            if e < s {
                return Err("The end date cannot be before the start date.");
            }
        }

        // client
        let client_name = clean_line(&self.client_name);
        if client_name.chars().count() > 120 {
            return Err("The client name is too long (max 120 characters).");
        }
        let company_name = clean_line(&self.company_name);
        if company_name.chars().count() > 160 {
            return Err("The company name is too long (max 160 characters).");
        }
        let client_phone = clean_line(&self.client_phone);
        if client_phone.chars().count() > 40 || !client_phone.chars().all(|c| c.is_numeric() || " +-().".contains(c)) {
            return Err("The contact number can only contain digits, spaces and + - ( ) .");
        }
        let client_email = self.client_email.trim().to_string();
        if !client_email.is_empty() && !valid_email(&client_email) {
            return Err("The client's email address does not look right.");
        }
        let client_address = clean_block(&self.client_address);
        if client_address.chars().count() > 500 {
            return Err("The client's address is too long (max 500 characters).");
        }

        // billing
        let billing_type = self.billing_type.trim().to_string();
        if billing_def(&billing_type).is_none() {
            return Err("Choose how this ad is billed.");
        }
        let rate_minor = if billing_type == "none" {
            0
        } else {
            if client_name.is_empty() && company_name.is_empty() {
                return Err("Add the client name or company name, so the invoice has someone to bill.");
            }
            match parse_money(&self.rate) {
                Some(r) if r > 0 && r <= max_rate_minor(&billing_type) => r,
                _ => return Err("Enter the rate as a number greater than zero, for example 1500 or 2.50."),
            }
        };

        // only places of the same kind, each once
        let mut slots: Vec<String> = Vec::new();
        for key in &self.slots {
            if slot(key).map(|s| s.kind == kind).unwrap_or(false) && !slots.contains(key) {
                slots.push(key.clone());
            }
        }

        Ok(AdParsed {
            title,
            kind,
            image,
            link_url,
            new_tab: self.new_tab,
            starts_on: start.map(|d| d.format("%Y-%m-%d").to_string()),
            ends_on: end.map(|d| d.format("%Y-%m-%d").to_string()),
            is_active: self.is_active,
            slots,
            client_name,
            company_name,
            client_phone,
            client_email,
            client_address,
            billing_type,
            rate_minor,
        })
    }
}

// ======================= admin queries =======================
// The paged / filtered list, the cost calculation and the payments live in ad_billing.rs.

/// ad id -> the slot keys it is placed in
pub async fn slots_by_ad(pool: &MySqlPool) -> Result<HashMap<i32, Vec<String>>, sqlx::Error> {
    let rows: Vec<(i32, String)> = sqlx::query_as("SELECT ad_id, slot_key FROM ad_slot_ads ORDER BY slot_key").fetch_all(pool).await?;
    let mut map: HashMap<i32, Vec<String>> = HashMap::new();
    for (id, key) in rows {
        map.entry(id).or_default().push(key);
    }
    Ok(map)
}

#[derive(Debug, sqlx::FromRow)]
struct EditRow {
    title: String,
    kind: String,
    image: String,
    link_url: String,
    new_tab: bool,
    starts_on: String,
    ends_on: String,
    is_active: bool,
    client_name: String,
    company_name: String,
    client_phone: String,
    client_email: String,
    client_address: String,
    billing_type: String,
    rate_minor: i64,
}

pub async fn find(pool: &MySqlPool, id: i32) -> Result<Option<AdFields>, sqlx::Error> {
    let row = sqlx::query_as::<_, EditRow>(
        "SELECT title, kind, image, link_url, new_tab,
                COALESCE(DATE_FORMAT(starts_on, '%Y-%m-%d'), '') AS starts_on,
                COALESCE(DATE_FORMAT(ends_on, '%Y-%m-%d'), '') AS ends_on,
                is_active, client_name, company_name, client_phone, client_email, client_address,
                billing_type, rate_minor
           FROM ads WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let slots: Vec<String> = sqlx::query_scalar("SELECT slot_key FROM ad_slot_ads WHERE ad_id = ?").bind(id).fetch_all(pool).await?;
    Ok(Some(AdFields {
        title: r.title,
        kind: r.kind,
        image: r.image,
        link_url: r.link_url,
        new_tab: r.new_tab,
        starts_on: r.starts_on,
        ends_on: r.ends_on,
        is_active: r.is_active,
        slots,
        client_name: r.client_name,
        company_name: r.company_name,
        client_phone: r.client_phone,
        client_email: r.client_email,
        client_address: r.client_address,
        billing_type: r.billing_type,
        rate: if r.rate_minor > 0 { money_input(r.rate_minor) } else { String::new() },
    }))
}

async fn replace_slots(tx: &mut Transaction<'_, MySql>, id: i32, slots: &[String]) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM ad_slot_ads WHERE ad_id = ?").bind(id).execute(&mut **tx).await?;
    for key in slots {
        sqlx::query("INSERT IGNORE INTO ad_slot_ads (slot_key, ad_id) VALUES (?, ?)").bind(key).bind(id).execute(&mut **tx).await?;
    }
    Ok(())
}

pub async fn create(pool: &MySqlPool, a: &AdParsed) -> Result<i32, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let res = sqlx::query(
        "INSERT INTO ads (title, kind, image, link_url, new_tab, starts_on, ends_on, is_active,
                          client_name, company_name, client_phone, client_email, client_address,
                          billing_type, rate_minor, track_token)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, LEFT(SHA2(CONCAT(UUID(), RAND()), 256), 32))",
    )
    .bind(&a.title)
    .bind(&a.kind)
    .bind(&a.image)
    .bind(&a.link_url)
    .bind(a.new_tab)
    .bind(&a.starts_on)
    .bind(&a.ends_on)
    .bind(a.is_active)
    .bind(&a.client_name)
    .bind(&a.company_name)
    .bind(&a.client_phone)
    .bind(&a.client_email)
    .bind(&a.client_address)
    .bind(&a.billing_type)
    .bind(a.rate_minor)
    .execute(&mut *tx)
    .await?;
    let id = res.last_insert_id() as i32;
    replace_slots(&mut tx, id, &a.slots).await?;
    tx.commit().await?;
    Ok(id)
}

pub async fn update(pool: &MySqlPool, id: i32, a: &AdParsed) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE ads SET title = ?, kind = ?, image = ?, link_url = ?, new_tab = ?, starts_on = ?, ends_on = ?, is_active = ?,
                client_name = ?, company_name = ?, client_phone = ?, client_email = ?, client_address = ?,
                billing_type = ?, rate_minor = ?
          WHERE id = ?",
    )
    .bind(&a.title)
    .bind(&a.kind)
    .bind(&a.image)
    .bind(&a.link_url)
    .bind(a.new_tab)
    .bind(&a.starts_on)
    .bind(&a.ends_on)
    .bind(a.is_active)
    .bind(&a.client_name)
    .bind(&a.company_name)
    .bind(&a.client_phone)
    .bind(&a.client_email)
    .bind(&a.client_address)
    .bind(&a.billing_type)
    .bind(a.rate_minor)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    replace_slots(&mut tx, id, &a.slots).await?;
    tx.commit().await
}

pub async fn delete(pool: &MySqlPool, id: i32) -> Result<u64, sqlx::Error> {
    sqlx::query("DELETE FROM ads WHERE id = ?").bind(id).execute(pool).await.map(|r| r.rows_affected())
}

/// (slot key, ad id, ad title, status) for the placements overview
pub async fn placements(pool: &MySqlPool) -> Result<Vec<(String, i32, String, String)>, sqlx::Error> {
    sqlx::query_as(&format!(
        "SELECT s.slot_key, a.id, a.title, {STATUS_SQL}
           FROM ad_slot_ads s JOIN ads a ON a.id = s.ad_id
          ORDER BY s.slot_key, a.id"
    ))
    .fetch_all(pool)
    .await
}

// ======================= public API =======================

#[derive(Debug, Serialize)]
pub struct PublicAd {
    pub id: i32,
    /// banner | box | popup
    pub kind: String,
    /// picture description
    pub alt: String,
    /// absolute URL of the picture
    pub image: String,
    /// link to use for the click: goes through the API so clicks are counted. Empty = not clickable.
    pub click_url: String,
    pub new_tab: bool,
}

/// Live ads per slot. Every slot of the requested page is present (an empty list when nothing is booked).
/// `page` = None returns all pages. `page` = "site" returns the popup slot.
pub async fn public_slots(pool: &MySqlPool, base: &str, page: Option<&str>) -> Result<BTreeMap<String, Vec<PublicAd>>, sqlx::Error> {
    let rows: Vec<(String, i32, String, String, String, String, bool)> = sqlx::query_as(
        "SELECT s.slot_key, a.id, a.title, a.kind, a.image, a.link_url, a.new_tab
           FROM ad_slot_ads s JOIN ads a ON a.id = s.ad_id
          WHERE a.is_active = 1 AND a.image <> ''
            AND (a.starts_on IS NULL OR a.starts_on <= CURDATE())
            AND (a.ends_on IS NULL OR a.ends_on >= CURDATE())
          ORDER BY s.slot_key, a.id",
    )
    .fetch_all(pool)
    .await?;

    let mut out: BTreeMap<String, Vec<PublicAd>> = SLOTS
        .iter()
        .filter(|s| page.map(|p| p == s.page).unwrap_or(true))
        .map(|s| (s.key.to_string(), Vec::new()))
        .collect();

    for (key, id, title, kind, image, link, new_tab) in rows {
        // stale rows for a place that no longer exists, or an ad of the wrong kind, are ignored
        let Some(def) = slot(&key) else { continue };
        if def.kind != kind {
            continue;
        }
        let Some(list) = out.get_mut(&key) else { continue };
        list.push(PublicAd {
            id,
            kind,
            alt: title,
            image: if image.starts_with('/') { format!("{base}{image}") } else { image },
            click_url: if valid_ad_link(&link) { format!("{base}/api/ads/{id}/click") } else { String::new() },
            new_tab,
        });
    }
    Ok(out)
}

/// The address a click on this ad should lead to.
pub async fn link_for(pool: &MySqlPool, id: i32) -> Result<Option<String>, sqlx::Error> {
    let link: Option<String> = sqlx::query_scalar("SELECT link_url FROM ads WHERE id = ? AND is_active = 1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(link.filter(|l| valid_ad_link(l)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placements_match_the_template() {
        let count = |page: &str, kind: &str| SLOTS.iter().filter(|s| s.page == page && s.kind == kind).count();
        assert_eq!((count("home", "box"), count("home", "banner")), (2, 3), "front page: 2 boxes + 3 banners");
        assert_eq!((count("category", "box"), count("category", "banner")), (0, 1), "category page: 1 banner");
        assert_eq!((count("tag", "box"), count("tag", "banner")), (0, 1), "tag page: 1 banner");
        assert_eq!((count("article", "box"), count("article", "banner")), (3, 2), "news page: 3 boxes + 2 banners");
        assert_eq!(
            (count("site", "popup"), count("site", "box"), count("site", "banner")),
            (1, 0, 0),
            "whole site: 1 popup"
        );
        let mut keys: Vec<_> = SLOTS.iter().map(|s| s.key).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), SLOTS.len(), "slot keys are unique");
        assert!(SLOTS.iter().all(|s| PAGES.iter().any(|(p, _)| *p == s.page)));
        assert!(SLOTS.iter().all(|s| KINDS.iter().any(|(k, _)| *k == s.kind)));
    }

    #[test]
    fn links() {
        for ok in ["https://shop.example.com/offer?x=1", "http://a.org", "/about", "/খবর/১"] {
            assert!(valid_ad_link(ok), "{ok}");
        }
        for bad in ["", "javascript:alert(1)", "data:text/html,x", "//evil.com", "mailto:a@b.com", "ftp://x", "https://a b.com", "/a b"] {
            assert!(!valid_ad_link(bad), "{bad:?}");
        }
    }

    fn fields() -> AdFields {
        AdFields {
            title: "  Insurance   promo ".into(),
            kind: "banner".into(),
            image: "/uploads/2026/11/abc.png".into(),
            link_url: "https://example.com".into(),
            new_tab: true,
            starts_on: "2026-11-01".into(),
            ends_on: "2026-11-30".into(),
            is_active: true,
            slots: vec!["home_banner_1".into(), "home_box_1".into(), "home_banner_1".into(), "nope".into(), "tag_banner_1".into()],
            client_name: "Rahim".into(),
            company_name: "Acme Ltd".into(),
            billing_type: "cpc".into(),
            rate: "2.50".into(),
            ..Default::default()
        }
    }

    #[test]
    fn parse_keeps_only_matching_slots() {
        let p = fields().parse().unwrap();
        assert_eq!(p.title, "Insurance promo");
        assert_eq!(p.slots, vec!["home_banner_1", "tag_banner_1"], "a box slot, a duplicate and an unknown slot are dropped");
        assert_eq!(p.starts_on.as_deref(), Some("2026-11-01"));
    }

    #[test]
    fn popup_only_goes_into_the_popup_place() {
        let mut f = fields();
        f.kind = "popup".into();
        f.slots = vec!["home_banner_1".into(), "site_popup".into(), "home_box_1".into()];
        let p = f.parse().unwrap();
        assert_eq!(p.slots, vec!["site_popup"], "a popup can only be placed in the popup place");

        let mut f = fields();
        f.slots = vec!["site_popup".into(), "home_banner_1".into()];
        assert_eq!(f.parse().unwrap().slots, vec!["home_banner_1"], "a banner cannot be placed in the popup place");
    }

    #[test]
    fn parse_rejections() {
        let mut f = fields();
        f.image = String::new();
        assert!(f.parse().is_err(), "picture required");
        let mut f = fields();
        f.image = "https://evil.com/x.png".into();
        assert!(f.parse().is_err());
        let mut f = fields();
        f.kind = "poster".into();
        assert!(f.parse().is_err(), "unknown type");
        let mut f = fields();
        f.link_url = "javascript:alert(1)".into();
        assert!(f.parse().is_err());
        let mut f = fields();
        f.ends_on = "2026-10-01".into();
        assert!(f.parse().is_err(), "end before start");
        let mut f = fields();
        f.starts_on = "01-11-2026".into();
        assert!(f.parse().is_err());
        let mut f = fields();
        f.link_url = String::new();
        f.starts_on = String::new();
        f.ends_on = String::new();
        assert!(f.parse().is_ok(), "link and dates are optional");
    }

    #[test]
    fn client_and_billing_rules() {
        let p = fields().parse().unwrap();
        assert_eq!((p.billing_type.as_str(), p.rate_minor), ("cpc", 250));
        assert_eq!(p.company_name, "Acme Ltd");

        let mut f = fields();
        f.rate = "0".into();
        assert!(f.parse().is_err(), "a billed ad needs a rate");
        let mut f = fields();
        f.rate = "abc".into();
        assert!(f.parse().is_err());
        let mut f = fields();
        f.billing_type = "weekly".into();
        assert!(f.parse().is_err(), "unknown billing type");
        let mut f = fields();
        f.client_name.clear();
        f.company_name.clear();
        assert!(f.parse().is_err(), "a billed ad needs someone to bill");

        let mut f = fields();
        f.billing_type = "none".into();
        f.rate = String::new();
        f.client_name.clear();
        f.company_name.clear();
        assert_eq!(f.parse().unwrap().rate_minor, 0, "a free ad needs neither client nor rate");

        let mut f = fields();
        f.client_email = "not an email".into();
        assert!(f.parse().is_err());
        let mut f = fields();
        f.client_email = "billing@acme.example".into();
        assert!(f.parse().is_ok());
        let mut f = fields();
        f.client_phone = "call me".into();
        assert!(f.parse().is_err());
        let mut f = fields();
        f.client_phone = "+880 1700-000000".into();
        f.client_address = "  House 1 \n\n Road 2  ".into();
        assert_eq!(f.parse().unwrap().client_address, "House 1\nRoad 2");
    }
}