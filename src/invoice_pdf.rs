//! A small, dependency-free writer for a one-page A4 invoice.
//!
//! It uses the PDF built-in Helvetica fonts, so nothing has to be shipped or embedded and no crate
//! version can break it. The price of that: only plain Latin text can be printed. Any other character
//! (for example Bengali) is printed as "?". Everything else on the invoice is unaffected.

use std::fmt::Write as _;
use rustybuzz::{Direction, Face, UnicodeBuffer};

static BENGALI_TTF: &[u8] = include_bytes!("../static/admin/fonts/NotoSansBengali-Regular.ttf");

thread_local! {
    static BN: Option<Face<'static>> = Face::from_slice(BENGALI_TTF, 0);
}

fn is_bn(c: char) -> bool {
    matches!(c, '\u{0980}'..='\u{09FF}' | '\u{200C}' | '\u{200D}')
        && BN.with(|f| f.is_some())
}

/// Splits text into (is_bengali, run) pieces.
fn runs(s: &str) -> Vec<(bool, String)> {
    let mut out: Vec<(bool, String)> = Vec::new();
    for c in s.chars() {
        let bn = is_bn(c);
        match out.last_mut() {
            Some((b, t)) if *b == bn => t.push(c),
            _ => out.push((bn, c.to_string())),
        }
    }
    out
}

struct Glyph {
    id: u16,
    adv: f32, // all in em units (multiply by font size)
    dx: f32,
    dy: f32,
}

fn shape_bn(s: &str) -> Vec<Glyph> {
    BN.with(|face| {
        let Some(face) = face else { return Vec::new() };
        let upem = face.units_per_em() as f32;
        let mut buf = UnicodeBuffer::new();
        buf.push_str(s);
        buf.set_direction(Direction::LeftToRight);
        buf.set_script(rustybuzz::script::BENGALI);
        let out = rustybuzz::shape(face, &[], buf);
        out.glyph_infos()
            .iter()
            .zip(out.glyph_positions())
            .map(|(i, p)| Glyph {
                id: i.glyph_id as u16,
                adv: p.x_advance as f32 / upem,
                dx: p.x_offset as f32 / upem,
                dy: p.y_offset as f32 / upem,
            })
            .collect()
    })
}

const LEFT: f32 = 48.0;
const RIGHT: f32 = 547.0;

#[derive(Default, Clone)]
pub struct InvoiceLine {
    pub description: String,
    pub qty: String,
    pub rate: String,
    pub amount: String,
}

#[derive(Default, Clone)]
pub struct InvoicePayment {
    pub date: String,
    pub method: String,
    pub note: String,
    pub amount: String,
}

/// A picture for the header: RGB, 8 bits per channel, no transparency (flattened on white).
#[derive(Clone)]
pub struct Logo {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// Everything is already formatted text; money included.
#[derive(Default, Clone)]
pub struct Invoice {
    pub number: String,
    pub issued_on: String,
    pub currency: String,
    pub issuer_name: String,
    /// The portal's name as a picture. When present it is drawn instead of `issuer_name`.
    pub logo: Option<Logo>,
    pub issuer_lines: Vec<String>,
    pub bill_to: Vec<String>,
    pub period: String,
    pub impressions: String,
    pub clicks: String,
    pub ctr: String,
    pub line: InvoiceLine,
    pub total: String,
    pub paid: String,
    pub due: String,
    /// e.g. "PAID IN FULL", "BALANCE DUE"
    pub status_text: String,
    pub payments: Vec<InvoicePayment>,
    /// payments that did not fit on the page
    pub earlier_payments: usize,
}

// Helvetica glyph widths (1/1000 em) for ASCII 32..=126.
const WIDTHS: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, // 32-41
    389, 584, 278, 333, 278, 278, 556, 556, 556, 556, // 42-51
    556, 556, 556, 556, 556, 556, 278, 278, 584, 584, // 52-61
    584, 556, 1015, 667, 667, 722, 722, 667, 611, 778, // 62-71
    722, 278, 500, 667, 556, 833, 722, 778, 667, 778, // 72-81
    722, 667, 611, 722, 667, 944, 667, 667, 611, 278, // 82-91
    278, 278, 469, 556, 333, 556, 556, 500, 556, 556, // 92-101
    278, 556, 556, 222, 222, 500, 222, 833, 556, 556, // 102-111
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, // 112-121
    500, 334, 260, 334, 584, // 122-126
];

/// Plain ASCII only; typographic punctuation is mapped, everything else becomes "?".
fn ascii(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            ' '..='~' => c,
            '\u{2013}' | '\u{2014}' => '-',
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201C}' | '\u{201D}' => '"',
            '\u{A0}' | '\t' | '\n' | '\r' => ' ',
            _ => '?',
        })
        .collect()
}

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in ascii(s).chars() {
        if matches!(c, '(' | ')' | '\\') {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

/// Width in points. Bold is approximated (digits, which are what we right-align, are identical).
fn text_width(s: &str, size: f32, bold: bool) -> f32 {
    let units: u32 = ascii(s).chars().map(|c| WIDTHS[c as usize - 32] as u32).sum();
    units as f32 * size / 1000.0 * if bold { 1.07 } else { 1.0 }
}

fn wrap(s: &str, size: f32, max: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for para in s.split('\n') {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            let mut word = word.to_string();
            // a single word wider than the column is cut
            while text_width(&word, size, false) > max && word.chars().count() > 1 {
                let mut cut = String::new();
                for ch in word.chars() {
                    let mut t = cut.clone();
                    t.push(ch);
                    if text_width(&t, size, false) > max {
                        break;
                    }
                    cut = t;
                }
                if cut.is_empty() {
                    break;
                }
                let rest: String = word.chars().skip(cut.chars().count()).collect();
                if !cur.is_empty() {
                    lines.push(std::mem::take(&mut cur));
                }
                lines.push(cut);
                word = rest;
            }
            let candidate = if cur.is_empty() { word.clone() } else { format!("{cur} {word}") };
            if cur.is_empty() || text_width(&candidate, size, false) <= max {
                cur = candidate;
            } else {
                lines.push(std::mem::take(&mut cur));
                cur = word;
            }
        }
        lines.push(cur);
    }
    lines
}

/// One line, shortened with "..." so it fits.
fn clip(s: &str, size: f32, max: f32) -> String {
    let s = s.replace(['\n', '\r', '\t'], " ");
    if text_width(&s, size, false) <= max {
        return s;
    }
    let mut out: String = s.clone();
    while !out.is_empty() && text_width(&format!("{out}..."), size, false) > max {
        out.pop();
    }
    format!("{out}...")
}

#[derive(Default)]
struct Canvas {
    ops: String,
    uses_bn: bool,
}

impl Canvas {
    fn put(&mut self, x: f32, y: f32, size: f32, bold: bool, gray: f32, s: &str) {
        let mut pen = x;
        for (bn, run) in runs(s) {
            if bn {
                self.uses_bn = true;
                for g in shape_bn(&run) {
                    // bold Bengali = fill + thin stroke (no second font needed)
                    let (pre, mode, post) = if bold {
                        (format!("{:.2} G 0.35 w ", gray), "2 Tr ", " 0 Tr")
                    } else {
                        (String::new(), "", "")
                    };
                    let _ = writeln!(
                        self.ops,
                        "{}BT {:.2} g {}/F3 {:.1} Tf {:.2} {:.2} Td <{:04X}> Tj{} ET",
                        pre, gray, mode, size,
                        pen + g.dx * size, y + g.dy * size, g.id, post
                    );
                    pen += g.adv * size;
                }
            } else {
                let _ = writeln!(
                    self.ops,
                    "BT {:.2} g /{} {:.1} Tf {:.2} {:.2} Td ({}) Tj ET",
                    gray, if bold { "F2" } else { "F1" }, size, pen, y, escape(&run)
                );
                pen += text_width(&run, size, bold);
            }
        }
    }

    fn right(&mut self, x_right: f32, y: f32, size: f32, bold: bool, gray: f32, s: &str) {
        let w = text_width(s, size, bold);
        self.put(x_right - w, y, size, bold, gray, s);
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, gray: f32) {
        let _ = writeln!(self.ops, "{:.2} g {:.2} {:.2} {:.2} {:.2} re f", gray, x, y, w, h);
    }

    /// Draw the logo (object /Im1) with its lower-left corner at x, y.
    fn image(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let _ = writeln!(self.ops, "q {:.2} 0 0 {:.2} {:.2} {:.2} cm /Im1 Do Q", w, h, x, y);
    }

    fn rule(&mut self, x1: f32, x2: f32, y: f32, gray: f32) {
        let _ = writeln!(self.ops, "{:.2} G 0.8 w {:.2} {:.2} m {:.2} {:.2} l S", gray, x1, y, x2, y);
    }
}

fn layout(inv: &Invoice) -> (String, bool) {
    let mut c = Canvas::default();

    // ---- header: issuer on the left, title and number on the right
    let mut y = if let Some(logo) = &inv.logo {
        // fit into 200 x 48 points
        let scale = (200.0 / logo.width as f32).min(48.0 / logo.height as f32);
        let (w, h) = (logo.width as f32 * scale, logo.height as f32 * scale);
        c.image(LEFT, 802.0 - h, w, h);
        802.0 - h - 14.0
    } else {
        c.put(LEFT, 794.0, 15.0, true, 0.0, &inv.issuer_name);
        794.0 - 15.0
    };
    for l in inv.issuer_lines.iter().flat_map(|l| wrap(l, 9.0, 270.0)) {
        c.put(LEFT, y, 9.0, false, 0.4, &l);
        y -= 12.0;
    }
    let issuer_bottom = y;
    c.right(RIGHT, 790.0, 24.0, true, 0.0, "INVOICE");
    c.right(RIGHT, 768.0, 10.0, false, 0.0, &format!("No. {}", inv.number));
    c.right(RIGHT, 754.0, 10.0, false, 0.0, &format!("Date: {}", inv.issued_on));
    c.right(RIGHT, 740.0, 10.0, true, 0.0, &inv.status_text);

    // ---- bill to (left) and campaign facts (right)
    let top = issuer_bottom.min(724.0) - 26.0;
    let mut y = top;
    c.put(LEFT, y, 8.0, true, 0.45, "BILL TO");
    y -= 14.0;
    for (i, l) in inv.bill_to.iter().flat_map(|l| wrap(l, 10.0, 260.0)).enumerate() {
        c.put(LEFT, y, 10.0, i == 0, 0.0, &l);
        y -= 13.0;
    }
    c.put(330.0, top, 8.0, true, 0.45, "CAMPAIGN PERIOD");
    c.put(330.0, top - 14.0, 10.0, false, 0.0, &inv.period);
    c.put(330.0, top - 32.0, 10.0, false, 0.0, &format!("Impressions: {}", inv.impressions));
    c.put(330.0, top - 45.0, 10.0, false, 0.0, &format!("Clicks: {}", inv.clicks));
    c.put(330.0, top - 58.0, 10.0, false, 0.0, &format!("Click-through rate: {}", inv.ctr));
    let mut y = y.min(top - 58.0) - 26.0;

    // ---- the line item
    c.rect(LEFT, y - 6.0, RIGHT - LEFT, 20.0, 0.92);
    c.put(LEFT + 8.0, y, 9.0, true, 0.0, "DESCRIPTION");
    c.right(360.0, y, 9.0, true, 0.0, "QTY");
    c.right(450.0, y, 9.0, true, 0.0, "RATE");
    c.right(RIGHT - 8.0, y, 9.0, true, 0.0, &format!("AMOUNT ({})", inv.currency));
    y -= 24.0;
    let desc = wrap(&inv.line.description, 10.0, 215.0);
    for (i, l) in desc.iter().enumerate() {
        c.put(LEFT + 8.0, y - i as f32 * 13.0, 10.0, false, 0.0, l);
    }
    c.right(360.0, y, 10.0, false, 0.0, &inv.line.qty);
    c.right(450.0, y, 10.0, false, 0.0, &inv.line.rate);
    c.right(RIGHT - 8.0, y, 10.0, false, 0.0, &inv.line.amount);
    y -= desc.len() as f32 * 13.0 + 4.0;
    c.rule(LEFT, RIGHT, y, 0.8);
    y -= 22.0;

    // ---- totals
    let label_x = 330.0;
    c.put(label_x, y, 10.0, false, 0.0, "Total cost to date");
    c.right(RIGHT - 8.0, y, 10.0, false, 0.0, &inv.total);
    y -= 16.0;
    c.put(label_x, y, 10.0, false, 0.0, "Paid to date");
    c.right(RIGHT - 8.0, y, 10.0, false, 0.0, &inv.paid);
    y -= 9.0;
    c.rule(label_x, RIGHT, y, 0.8);
    y -= 17.0;
    c.put(label_x, y, 12.0, true, 0.0, &format!("Balance due ({})", inv.currency));
    c.right(RIGHT - 8.0, y, 12.0, true, 0.0, &inv.due);
    y -= 38.0;

    // ---- payments received
    if !inv.payments.is_empty() {
        c.put(LEFT, y, 10.0, true, 0.0, "PAYMENTS RECEIVED");
        y -= 16.0;
        c.rect(LEFT, y - 6.0, RIGHT - LEFT, 18.0, 0.92);
        c.put(LEFT + 8.0, y, 8.5, true, 0.0, "DATE");
        c.put(130.0, y, 8.5, true, 0.0, "METHOD");
        c.put(230.0, y, 8.5, true, 0.0, "NOTE");
        c.right(RIGHT - 8.0, y, 8.5, true, 0.0, "AMOUNT");
        y -= 18.0;
        for p in &inv.payments {
            c.put(LEFT + 8.0, y, 9.5, false, 0.0, &p.date);
            c.put(130.0, y, 9.5, false, 0.0, &clip(&p.method, 9.5, 90.0));
            c.put(230.0, y, 9.5, false, 0.0, &clip(&p.note, 9.5, 230.0));
            c.right(RIGHT - 8.0, y, 9.5, false, 0.0, &p.amount);
            y -= 15.0;
        }
        if inv.earlier_payments > 0 {
            c.put(LEFT + 8.0, y, 8.5, false, 0.45, &format!("... and {} earlier payment(s) not listed", inv.earlier_payments));
        }
    }

    // ---- footer
    c.put(
        LEFT,
        40.0,
        8.0,
        false,
        0.45,
        &format!("Amounts are calculated up to {}, from the impressions, clicks and run time recorded for this ad.", inv.issued_on),
    );
    (c.ops, c.uses_bn)
}

/// The finished PDF file.
pub fn render(inv: &Invoice) -> Vec<u8> {
    let (content, uses_bn) = layout(inv);

    let base = 6 + inv.logo.is_some() as usize; // objects before the font
    let font_res = if uses_bn { format!(" /F3 {} 0 R", base + 1) } else { String::new() };

    // object 7 is the logo picture, when there is one
    let image_object = inv.logo.as_ref().map(|l| {
        let mut o = format!(
            "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
            l.width,
            l.height,
            l.rgb.len()
        )
        .into_bytes();
        o.extend_from_slice(&l.rgb);
        o.extend_from_slice(b"\nendstream");
        o
    });
    let xobjects = if image_object.is_some() { " /XObject << /Im1 7 0 R >>" } else { "" };

    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 4 0 R /F2 5 0 R{font_res} >>{xobjects} >> /Contents 6 0 R >>").into_bytes(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>".to_vec(),
        // the content is pure ASCII, so its length in bytes is its length in characters
        format!("<< /Length {} >>\nstream\n{}endstream", content.len(), content).into_bytes(),
    ];
    if let Some(o) = image_object {
        objects.push(o);
    }

    if uses_bn {
        let n = base;
        objects.push(format!("<< /Type /Font /Subtype /Type0 /BaseFont /NotoSansBengali /Encoding /Identity-H /DescendantFonts [{} 0 R] >>", n + 2).into_bytes());
        objects.push(format!("<< /Type /Font /Subtype /CIDFontType2 /BaseFont /NotoSansBengali /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor {} 0 R /CIDToGIDMap /Identity /DW 1000 >>", n + 3).into_bytes());
        objects.push(format!("<< /Type /FontDescriptor /FontName /NotoSansBengali /Flags 4 /FontBBox [-200 -300 1200 1100] /ItalicAngle 0 /Ascent 1000 /Descent -300 /CapHeight 700 /StemV 80 /FontFile2 {} 0 R >>", n + 4).into_bytes());
        let mut f = format!("<< /Length {} /Length1 {} >>\nstream\n", BENGALI_TTF.len(), BENGALI_TTF.len()).into_bytes();
        f.extend_from_slice(BENGALI_TTF);
        f.extend_from_slice(b"\nendstream");
        objects.push(f);
    }

    let mut out: Vec<u8> = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (i, o) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n", objects.len() + 1, xref).as_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Invoice {
        Invoice {
            number: "INV-00012".into(),
            issued_on: "2026-11-29".into(),
            currency: "BDT".into(),
            issuer_name: "Daily News Ltd".into(),
            logo: None,
            issuer_lines: vec!["House 1, Road 2 (Block B)".into(), "billing@news.example".into()],
            bill_to: vec!["Rahim Uddin".into(), "Acme Ltd".into(), "12 Some Street\nCity".into()],
            period: "2026-11-01 to 2026-11-30".into(),
            impressions: "120,000".into(),
            clicks: "1,800".into(),
            ctr: "1.50%".into(),
            line: InvoiceLine {
                description: "Insurance promo (Banner) A\\B".into(),
                qty: "1,800 clicks".into(),
                rate: "2.50".into(),
                amount: "4,500.00".into(),
            },
            total: "4,500.00".into(),
            paid: "2,000.00".into(),
            due: "2,500.00".into(),
            status_text: "BALANCE DUE".into(),
            payments: vec![InvoicePayment { date: "2026-11-10".into(), method: "Cash".into(), note: "Advance \u{0E01}".into(), amount: "2,000.00".into() }],
            earlier_payments: 0,
        }
    }

    /// startxref points at "xref", and every xref entry points at "<n> 0 obj"
    fn check_structure(pdf: Vec<u8>, objects: usize) {
        let text = String::from_utf8(pdf).expect("ASCII output for this test data");
        assert!(text.starts_with("%PDF-1.4\n"));
        assert!(text.ends_with("%%EOF\n"));
        let after = text.rsplit("startxref\n").next().unwrap();
        let xref_pos: usize = after.lines().next().unwrap().parse().unwrap();
        assert!(text[xref_pos..].starts_with("xref\n"));
        let entries: Vec<&str> = text[xref_pos..].lines().skip(3).take(objects).collect();
        assert_eq!(entries.len(), objects);
        for (i, e) in entries.iter().enumerate() {
            assert_eq!(e.len() + 1, 20, "each xref entry is 20 bytes: {e:?}");
            let off: usize = e[..10].parse().unwrap();
            assert!(text[off..].starts_with(&format!("{} 0 obj", i + 1)));
        }
    }

    #[test]
    fn pdf_structure_is_consistent() {
        check_structure(render(&sample()), 6);
    }

    #[test]
    fn pdf_with_a_logo_has_the_image_object() {
        let mut inv = sample();
        // bytes are plain ASCII ("F") only so the test can read the file as text
        inv.logo = Some(Logo { width: 2, height: 2, rgb: vec![70; 12] });
        let pdf = render(&inv);
        let text = String::from_utf8(pdf.clone()).unwrap();
        assert!(text.contains("/Subtype /Image /Width 2 /Height 2"));
        assert!(text.contains("/Im1 Do"));
        assert!(!text.contains("(Daily News Ltd)"), "the picture replaces the text name");
        check_structure(pdf, 7);
    }

    #[test]
    fn text_is_escaped_and_non_latin_is_replaced() {
        let text = String::from_utf8(render(&sample())).unwrap();
        assert!(text.contains("Block B\\)"), "parentheses are escaped");
        assert!(text.contains("A\\\\B"), "backslashes are escaped");
        assert!(text.contains("Advance ?"), "a Bengali letter is printed as ?");
    }

    #[test]
    fn widths_and_wrapping() {
        assert!((text_width("0", 10.0, false) - 5.56).abs() < 0.001);
        assert!(text_width("1,234.00", 10.0, true) > 0.0);
        let lines = wrap("one two three four five six seven", 10.0, 60.0);
        assert!(lines.len() > 1);
        assert!(lines.iter().all(|l| text_width(l, 10.0, false) <= 60.0 + 0.01));
        assert_eq!(wrap("a\nb", 10.0, 100.0), vec!["a", "b"]);
        assert!(clip("a very long note that does not fit", 9.5, 50.0).ends_with("..."));
    }

    #[test]
    fn bengali_is_embedded() {
        let mut inv = sample();
        inv.bill_to[0] = "রহিম উদ্দিন".into();
        let pdf = render(&inv);
        let has = |n: &[u8]| pdf.windows(n.len()).any(|w| w == n);
        assert!(has(b"/Subtype /Type0"));
        assert!(has(b"/F3 "));
    }
}