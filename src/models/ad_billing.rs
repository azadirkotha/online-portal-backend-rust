//! Ad billing: money helpers, the cost calculation, payments, the filtered + paged admin list
//! and the query behind the client's live statistics.
//!
//! The cost of an ad is always calculated in SQL (COST_SQL), from the ad's current rate and its
//! recorded impressions, clicks and run time. That way the list, its filters, the totals, the billing
//! page and the invoice all use the very same number.
//!
//! Money is stored in minor units (cents / paisa) as BIGINT. Never use floats for it.

use sqlx::MySqlPool;

use super::ad;
use super::profile::clean_line;

/// Largest rate per click / view / day / hour: 100,000.00
pub const MAX_RATE_MINOR: i64 = 10_000_000;
/// Largest flat price or single payment: 1,000,000,000.00
pub const MAX_FLAT_MINOR: i64 = 100_000_000_000;
pub const PER_PAGE: i64 = 20;

pub fn max_rate_minor(billing: &str) -> i64 {
    if billing == "flat" {
        MAX_FLAT_MINOR
    } else {
        MAX_RATE_MINOR
    }
}

/// The currency printed on screens and invoices. Set INVOICE_CURRENCY to change it.
pub fn currency() -> String {
    std::env::var("INVOICE_CURRENCY").ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| "BDT".to_string())
}

// ======================= money =======================

/// "1500", "1,500.5", "2.50" -> minor units. At most two decimals, no sign.
pub fn parse_money(s: &str) -> Option<i64> {
    let s: String = s.trim().chars().filter(|c| *c != ',' && !c.is_whitespace()).collect();
    if s.is_empty() {
        return None;
    }
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, f),
        None => (s.as_str(), ""),
    };
    if whole.is_empty() && frac.is_empty() {
        return None;
    }
    if !whole.chars().all(|c| c.is_ascii_digit()) || !frac.chars().all(|c| c.is_ascii_digit()) || frac.len() > 2 || whole.len() > 12 {
        return None;
    }
    let w: i64 = if whole.is_empty() { 0 } else { whole.parse().ok()? };
    let f: i64 = match frac.len() {
        0 => 0,
        1 => frac.parse::<i64>().ok()? * 10,
        _ => frac.parse().ok()?,
    };
    Some(w * 100 + f)
}

/// 123456 -> "1,234.56"
pub fn fmt_money(minor: i64) -> String {
    let m = minor.unsigned_abs();
    let sign = if minor < 0 { "-" } else { "" };
    format!("{}{}.{:02}", sign, group_int((m / 100) as i64), m % 100)
}

/// 123456 -> "1234.56" (for form fields)
pub fn money_input(minor: i64) -> String {
    let m = minor.unsigned_abs();
    format!("{}.{:02}", m / 100, m % 100)
}

/// 1234567 -> "1,234,567"
pub fn group_int(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if n < 0 {
        out.push('-');
    }
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn ctr_text(impressions: i64, clicks: i64) -> String {
    if impressions > 0 {
        format!("{:.2}%", clicks as f64 * 100.0 / impressions as f64)
    } else {
        "–".to_string()
    }
}

pub fn schedule_text(starts_on: &str, ends_on: &str) -> String {
    match (starts_on.is_empty(), ends_on.is_empty()) {
        (true, true) => "Always".to_string(),
        (false, true) => format!("From {starts_on}"),
        (true, false) => format!("Until {ends_on}"),
        (false, false) => format!("{starts_on} to {ends_on}"),
    }
}

pub fn pay_label(pay_status: &str) -> &'static str {
    match pay_status {
        "paid" => "Paid",
        "partial" => "Part paid",
        "unpaid" => "Unpaid",
        _ => "Nothing due",
    }
}

// ======================= the cost, calculated in SQL =======================

pub const STATUS_SQL: &str = "CASE WHEN a.is_active = 0 THEN 'paused'
                               WHEN a.starts_on IS NOT NULL AND a.starts_on > CURDATE() THEN 'scheduled'
                               WHEN a.ends_on IS NOT NULL AND a.ends_on < CURDATE() THEN 'expired'
                               ELSE 'live' END";

/// Cost so far, in minor units.
///  flat    the agreed price
///  cpc     clicks x rate
///  cpm     impressions x rate / 1000 (rounded down)
///  daily   rate x days  (first day .. last day or today, both included)
///  hourly  rate x full hours  (start of the first day .. end of the last day or now)
/// Time-based billing follows the booked dates, not the on/off switch. When there is no first day,
/// the day the ad was created is used.
const COST_SQL: &str = "CAST(CASE a.billing_type
        WHEN 'flat' THEN a.rate_minor
        WHEN 'cpc' THEN a.clicks * a.rate_minor
        WHEN 'cpm' THEN (a.impressions * a.rate_minor) DIV 1000
        WHEN 'daily' THEN a.rate_minor * GREATEST(0, DATEDIFF(LEAST(COALESCE(a.ends_on, CURDATE()), CURDATE()), COALESCE(a.starts_on, DATE(a.created_at))) + 1)
        WHEN 'hourly' THEN a.rate_minor * GREATEST(0, TIMESTAMPDIFF(HOUR,
                CAST(COALESCE(a.starts_on, DATE(a.created_at)) AS DATETIME),
                LEAST(COALESCE(CAST(DATE_ADD(a.ends_on, INTERVAL 1 DAY) AS DATETIME), NOW()), NOW())))
        ELSE 0 END AS SIGNED)";

const PAID_SQL: &str = "CAST(COALESCE((SELECT SUM(p.amount_minor) FROM ad_payments p WHERE p.ad_id = a.id), 0) AS SIGNED)";

/// One row per ad with cost, paid, due and payment status worked out.
/// `inner_where` is "" for the whole list or "WHERE a.id = ?" for a single ad.
fn base_sql(inner_where: &str) -> String {
    format!(
        "SELECT t.*,
                CAST(GREATEST(t.cost_minor - t.paid_minor, 0) AS SIGNED) AS due_minor,
                CASE WHEN t.billing_type = 'none' OR (t.cost_minor = 0 AND t.paid_minor = 0) THEN 'none'
                     WHEN t.paid_minor >= t.cost_minor THEN 'paid'
                     WHEN t.paid_minor > 0 THEN 'partial'
                     ELSE 'unpaid' END AS pay_status
           FROM (SELECT a.id, a.title, a.kind, a.image, a.link_url,
                        a.client_name, a.company_name, a.client_phone, a.client_email, a.client_address,
                        a.billing_type, a.rate_minor, a.track_token,
                        COALESCE(DATE_FORMAT(a.starts_on, '%Y-%m-%d'), '') AS starts_on,
                        COALESCE(DATE_FORMAT(a.ends_on, '%Y-%m-%d'), '') AS ends_on,
                        {STATUS_SQL} AS status, a.impressions, a.clicks,
                        {COST_SQL} AS cost_minor, {PAID_SQL} AS paid_minor
                   FROM ads a {inner_where}) t"
    )
}

#[derive(Debug, sqlx::FromRow)]
pub struct AdRow {
    pub id: i32,
    pub title: String,
    pub kind: String,
    pub image: String,
    pub link_url: String,
    pub client_name: String,
    pub company_name: String,
    pub client_phone: String,
    pub client_email: String,
    pub client_address: String,
    pub billing_type: String,
    pub rate_minor: i64,
    pub track_token: Option<String>,
    pub starts_on: String,
    pub ends_on: String,
    /// live | scheduled | paused | expired
    pub status: String,
    pub impressions: i64,
    pub clicks: i64,
    pub cost_minor: i64,
    pub paid_minor: i64,
    pub due_minor: i64,
    /// paid | partial | unpaid | none
    pub pay_status: String,
}

pub async fn get(pool: &MySqlPool, id: i32) -> Result<Option<AdRow>, sqlx::Error> {
    sqlx::query_as::<_, AdRow>(&format!("SELECT x.* FROM ({}) x", base_sql("WHERE a.id = ?")))
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// "12,340 clicks x 2.50" - how the cost came about, for the billing page.
pub fn usage_note(r: &AdRow) -> String {
    let rate = fmt_money(r.rate_minor);
    let qty = if r.rate_minor > 0 { r.cost_minor / r.rate_minor } else { 0 };
    match r.billing_type.as_str() {
        "flat" => "Fixed price".to_string(),
        "cpc" => format!("{} clicks x {}", group_int(r.clicks), rate),
        "cpm" => format!("{} views x {} per 1,000", group_int(r.impressions), rate),
        "daily" => format!("{} days x {}", group_int(qty), rate),
        "hourly" => format!("{} hours x {}", group_int(qty), rate),
        _ => "No charge".to_string(),
    }
}

/// Quantity and rate columns of the invoice line.
pub fn qty_and_rate(r: &AdRow) -> (String, String) {
    let rate = fmt_money(r.rate_minor);
    let qty = if r.rate_minor > 0 { r.cost_minor / r.rate_minor } else { 0 };
    match r.billing_type.as_str() {
        "flat" => ("1".to_string(), rate),
        "cpc" => (format!("{} clicks", group_int(r.clicks)), rate),
        "cpm" => (format!("{} views", group_int(r.impressions)), format!("{rate} / 1,000")),
        "daily" => (format!("{} days", group_int(qty)), rate),
        "hourly" => (format!("{} hours", group_int(qty)), rate),
        _ => ("1".to_string(), fmt_money(0)),
    }
}

pub async fn today(pool: &MySqlPool) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT DATE_FORMAT(CURDATE(), '%Y-%m-%d')").fetch_one(pool).await
}

// ======================= the filtered, paged list =======================

pub const STATUS_FILTERS: [(&str, &str); 4] = [("live", "Live"), ("scheduled", "Scheduled"), ("paused", "Paused"), ("expired", "Expired")];

/// "due" = anything still owed (unpaid or part paid)
pub const PAY_FILTERS: [(&str, &str); 5] = [
    ("due", "Has balance due"),
    ("unpaid", "Unpaid"),
    ("partial", "Part paid"),
    ("paid", "Paid"),
    ("none", "Nothing due"),
];

#[derive(Debug, Clone, Default)]
pub struct AdFilter {
    pub status: String,
    pub pay: String,
    pub q: String,
}

impl AdFilter {
    /// Anything that is not a known value is ignored (a hand-edited address never causes an error).
    pub fn new(status: &str, pay: &str, q: &str) -> Self {
        let (status, pay) = (status.trim(), pay.trim());
        Self {
            status: if STATUS_FILTERS.iter().any(|(k, _)| *k == status) { status.to_string() } else { String::new() },
            pay: if PAY_FILTERS.iter().any(|(k, _)| *k == pay) { pay.to_string() } else { String::new() },
            q: clean_line(q).chars().take(100).collect(),
        }
    }

    pub fn is_active(&self) -> bool {
        !(self.status.is_empty() && self.pay.is_empty() && self.q.is_empty())
    }

    /// LIKE pattern for the search box, with % _ and \ escaped.
    fn like(&self) -> String {
        let mut s = String::from("%");
        for c in self.q.chars() {
            if matches!(c, '\\' | '%' | '_') {
                s.push('\\');
            }
            s.push(c);
        }
        s.push('%');
        s
    }
}

/// Binds, in order: status x2, pay x3, q + like x3.
const FILTER_SQL: &str = "(? = '' OR x.status = ?)
    AND (? = '' OR x.pay_status = ? OR (? = 'due' AND x.due_minor > 0))
    AND (? = '' OR x.title LIKE ? OR x.client_name LIKE ? OR x.company_name LIKE ?)";

#[derive(Debug, Default, sqlx::FromRow)]
pub struct Totals {
    pub total: i64,
    pub cost_minor: i64,
    pub paid_minor: i64,
    pub due_minor: i64,
}

pub struct Listing {
    pub rows: Vec<AdRow>,
    /// count and money of everything that matches the filter (all pages)
    pub totals: Totals,
    pub page: i64,
    pub pages: i64,
}

pub async fn list_page(pool: &MySqlPool, f: &AdFilter, page: i64, per: i64) -> Result<Listing, sqlx::Error> {
    let base = base_sql("");
    let like = f.like();

    let totals: Totals = sqlx::query_as(&format!(
        "SELECT COUNT(*) AS total,
                CAST(COALESCE(SUM(x.cost_minor), 0) AS SIGNED) AS cost_minor,
                CAST(COALESCE(SUM(x.paid_minor), 0) AS SIGNED) AS paid_minor,
                CAST(COALESCE(SUM(x.due_minor), 0) AS SIGNED) AS due_minor
           FROM ({base}) x WHERE {FILTER_SQL}"
    ))
    .bind(&f.status)
    .bind(&f.status)
    .bind(&f.pay)
    .bind(&f.pay)
    .bind(&f.pay)
    .bind(&f.q)
    .bind(&like)
    .bind(&like)
    .bind(&like)
    .fetch_one(pool)
    .await?;

    let pages = ((totals.total + per - 1) / per).max(1);
    let page = page.clamp(1, pages);

    let rows: Vec<AdRow> = sqlx::query_as(&format!("SELECT x.* FROM ({base}) x WHERE {FILTER_SQL} ORDER BY x.id DESC LIMIT ? OFFSET ?"))
        .bind(&f.status)
        .bind(&f.status)
        .bind(&f.pay)
        .bind(&f.pay)
        .bind(&f.pay)
        .bind(&f.q)
        .bind(&like)
        .bind(&like)
        .bind(&like)
        .bind(per)
        .bind((page - 1) * per)
        .fetch_all(pool)
        .await?;

    Ok(Listing { rows, totals, page, pages })
}

// ======================= pager helpers =======================

#[derive(Debug, PartialEq, Clone)]
pub enum PageItem {
    Page(i64),
    Gap,
}

/// 1 ... 4 5 [6] 7 8 ... 20: first, last and two either side of the current page.
pub fn page_items(current: i64, pages: i64) -> Vec<PageItem> {
    let mut out = Vec::new();
    let mut last = 0;
    for p in 1..=pages {
        if p == 1 || p == pages || (p - current).abs() <= 2 {
            if p - last > 1 {
                out.push(PageItem::Gap);
            }
            out.push(PageItem::Page(p));
            last = p;
        }
    }
    out
}

fn enc(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(b as char),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

/// Link to a page of the list that keeps the filter.
pub fn list_href(f: &AdFilter, page: i64) -> String {
    let mut parts = Vec::new();
    if !f.status.is_empty() {
        parts.push(format!("status={}", enc(&f.status)));
    }
    if !f.pay.is_empty() {
        parts.push(format!("pay={}", enc(&f.pay)));
    }
    if !f.q.is_empty() {
        parts.push(format!("q={}", enc(&f.q)));
    }
    if page > 1 {
        parts.push(format!("page={page}"));
    }
    if parts.is_empty() {
        "/ads".to_string()
    } else {
        format!("/ads?{}", parts.join("&"))
    }
}

// ======================= payments =======================

#[derive(Debug, sqlx::FromRow)]
pub struct Payment {
    pub id: i32,
    pub amount_minor: i64,
    pub paid_on: String,
    pub method: String,
    pub note: String,
}

pub async fn payments(pool: &MySqlPool, ad_id: i32) -> Result<Vec<Payment>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, amount_minor, DATE_FORMAT(paid_on, '%Y-%m-%d') AS paid_on, method, note
           FROM ad_payments WHERE ad_id = ? ORDER BY paid_on, id",
    )
    .bind(ad_id)
    .fetch_all(pool)
    .await
}

#[derive(Debug, Clone, Default)]
pub struct PaymentFields {
    pub amount: String,
    pub paid_on: String,
    pub method: String,
    pub note: String,
}

pub struct PaymentParsed {
    pub amount_minor: i64,
    /// None = today
    pub paid_on: Option<String>,
    pub method: String,
    pub note: String,
}

impl PaymentFields {
    pub fn parse(&self) -> Result<PaymentParsed, &'static str> {
        let amount_minor = match parse_money(&self.amount) {
            Some(a) if a > 0 && a <= MAX_FLAT_MINOR => a,
            _ => return Err("Enter the payment amount as a number greater than zero."),
        };
        let date = self.paid_on.trim();
        let paid_on = if date.is_empty() {
            None
        } else {
            chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|_| "The payment date is not a valid date.")?;
            Some(date.to_string())
        };
        let method = clean_line(&self.method);
        if method.chars().count() > 40 {
            return Err("The payment method is too long (max 40 characters).");
        }
        let note = clean_line(&self.note);
        if note.chars().count() > 200 {
            return Err("The note is too long (max 200 characters).");
        }
        Ok(PaymentParsed { amount_minor, paid_on, method, note })
    }
}

pub async fn add_payment(pool: &MySqlPool, ad_id: i32, p: &PaymentParsed) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO ad_payments (ad_id, amount_minor, paid_on, method, note) VALUES (?, ?, COALESCE(?, CURDATE()), ?, ?)")
        .bind(ad_id)
        .bind(p.amount_minor)
        .bind(&p.paid_on)
        .bind(&p.method)
        .bind(&p.note)
        .execute(pool)
        .await
        .map(|_| ())
}

pub async fn delete_payment(pool: &MySqlPool, ad_id: i32, payment_id: i32) -> Result<u64, sqlx::Error> {
    sqlx::query("DELETE FROM ad_payments WHERE id = ? AND ad_id = ?")
        .bind(payment_id)
        .bind(ad_id)
        .execute(pool)
        .await
        .map(|r| r.rows_affected())
}

// ======================= live report for the client =======================

#[derive(Debug, sqlx::FromRow)]
pub struct ReportRow {
    pub id: i32,
    pub title: String,
    pub status: String,
    pub starts_on: String,
    pub ends_on: String,
    pub impressions: i64,
    pub clicks: i64,
}

pub fn valid_token(t: &str) -> bool {
    t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Numbers of one ad, found by its secret token. No money, no client details.
pub async fn report_by_token(pool: &MySqlPool, token: &str) -> Result<Option<ReportRow>, sqlx::Error> {
    if !valid_token(token) {
        return Ok(None);
    }
    sqlx::query_as(&format!(
        "SELECT a.id, a.title, {STATUS_SQL} AS status,
                COALESCE(DATE_FORMAT(a.starts_on, '%Y-%m-%d'), '') AS starts_on,
                COALESCE(DATE_FORMAT(a.ends_on, '%Y-%m-%d'), '') AS ends_on,
                a.impressions, a.clicks
           FROM ads a WHERE a.track_token = ?"
    ))
    .bind(token)
    .fetch_optional(pool)
    .await
}

// `ad` is used by callers through this module for labels.
pub fn kind_label(kind: &str) -> &'static str {
    ad::kind_label(kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_parsing() {
        assert_eq!(parse_money("1500"), Some(150_000));
        assert_eq!(parse_money("2.5"), Some(250));
        assert_eq!(parse_money("2.50"), Some(250));
        assert_eq!(parse_money("1,500.75"), Some(150_075));
        assert_eq!(parse_money(".5"), Some(50));
        assert_eq!(parse_money("5."), Some(500));
        for bad in ["", " ", "abc", "1.234", "-5", "1e3", ".", "1.2.3", "1234567890123"] {
            assert_eq!(parse_money(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn money_formatting() {
        assert_eq!(fmt_money(150_075), "1,500.75");
        assert_eq!(fmt_money(5), "0.05");
        assert_eq!(fmt_money(0), "0.00");
        assert_eq!(fmt_money(-250), "-2.50");
        assert_eq!(money_input(150_050), "1500.50");
        assert_eq!(group_int(1_234_567), "1,234,567");
        assert_eq!(group_int(999), "999");
        assert_eq!(parse_money(&money_input(123_456)), Some(123_456), "round trip through the form");
    }

    #[test]
    fn pager() {
        use PageItem::*;
        assert_eq!(page_items(1, 1), vec![Page(1)]);
        assert_eq!(page_items(1, 10), vec![Page(1), Page(2), Page(3), Gap, Page(10)]);
        assert_eq!(page_items(5, 10), vec![Page(1), Page(2), Page(3), Page(4), Page(5), Page(6), Page(7), Gap, Page(10)]);
        assert_eq!(page_items(10, 10), vec![Page(1), Gap, Page(8), Page(9), Page(10)]);
    }

    #[test]
    fn filter_and_links() {
        let f = AdFilter::new("live", "bogus", "  acme   ltd ");
        assert_eq!((f.status.as_str(), f.pay.as_str(), f.q.as_str()), ("live", "", "acme ltd"));
        assert!(f.is_active());
        assert!(!AdFilter::new("", "", "").is_active());
        assert_eq!(list_href(&f, 1), "/ads?status=live&q=acme%20ltd");
        assert_eq!(list_href(&f, 3), "/ads?status=live&q=acme%20ltd&page=3");
        assert_eq!(list_href(&AdFilter::default(), 1), "/ads");
        assert_eq!(AdFilter::new("", "", "50%_off").like(), "%50\\%\\_off%");
    }

    #[test]
    fn payment_rules() {
        let ok = PaymentFields { amount: "500".into(), paid_on: "2026-11-20".into(), method: " Cash ".into(), note: String::new() };
        let p = ok.parse().unwrap();
        assert_eq!((p.amount_minor, p.paid_on.as_deref(), p.method.as_str()), (50_000, Some("2026-11-20"), "Cash"));
        assert!(PaymentFields { amount: "0".into(), ..Default::default() }.parse().is_err());
        assert!(PaymentFields { amount: "10".into(), paid_on: "20-11-2026".into(), ..Default::default() }.parse().is_err());
        assert!(PaymentFields { amount: "10".into(), ..Default::default() }.parse().unwrap().paid_on.is_none(), "empty date = today");
    }

    #[test]
    fn tokens() {
        assert!(valid_token("0123456789abcdef0123456789abcdef"));
        assert!(!valid_token("0123456789abcdef"));
        assert!(!valid_token("zzzz456789abcdef0123456789abcdef"));
    }
}