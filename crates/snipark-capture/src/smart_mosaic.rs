use snipark_domain::Rect;

use crate::ocr::{OcrLine, OcrResult};

/// Sub-mode for the screenshot Mosaic tool (Screenshot Overlay only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MosaicMode {
    #[default]
    Rect,
    Brush,
    Smart,
}

impl MosaicMode {
    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Brush,
            2 => Self::Smart,
            _ => Self::Rect,
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Rect => 0,
            Self::Brush => 1,
            Self::Smart => 2,
        }
    }
}

/// Classification of auto-detected sensitive data inside a screenshot OCR region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SensitiveKind {
    Phone,
    Email,
    IdCard,
    BankCard,
    IpAddress,
    SecretKey,
    Url,
}

/// A clickable text or sensitive-data bounding box detected within a capture selection.
#[derive(Debug, Clone, PartialEq)]
pub struct SmartMosaicBox {
    pub id: usize,
    /// Bounding rectangle in selection-local image pixel coordinates (top-left = `(0, 0)`).
    pub bounds: Rect,
    pub text: String,
    pub sensitive: Option<SensitiveKind>,
}

/// Byte span of a detected sensitive token inside a line of text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SensitiveSpan {
    start: usize,
    end: usize,
    kind: SensitiveKind,
}

/// Builds clickable smart-mosaic candidate boxes from an offline [`OcrResult`]:
/// - Every recognized text region becomes a clickable box;
/// - Sensitive substrings (phone numbers, emails, ID cards, Luhn-verified bank cards, IPv4
///   addresses, API keys/secrets, URLs) are isolated into highlighted sensitive boxes (using
///   word-level bounds when available, or proportional character-width slicing on line-only engines)
///   while preserving remaining non-sensitive text segments as clickable general boxes.
pub fn build_smart_mosaic_boxes(
    ocr: &OcrResult,
    image_w: u32,
    image_h: u32,
) -> Vec<SmartMosaicBox> {
    let img_w = image_w as f32;
    let img_h = image_h as f32;
    if img_w < 2.0 || img_h < 2.0 {
        return Vec::new();
    }

    let mut out: Vec<SmartMosaicBox> = Vec::new();

    for line in &ocr.lines {
        let trimmed = line.text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(line_rect) = clamp_rect_to_image(line.bounds, img_w, img_h) else {
            continue;
        };

        let spans = detect_sensitive_spans(&line.text);
        if spans.is_empty() {
            push_if_distinct(&mut out, line_rect, trimmed.to_string(), None);
            continue;
        }

        let non_sensitive_chars: usize = {
            let mut count = 0usize;
            let mut cursor = 0usize;
            for span in &spans {
                count += line.text[cursor..span.start]
                    .chars()
                    .filter(|c| !c.is_whitespace() && !matches!(c, ':' | '：' | '-' | '|'))
                    .count();
                cursor = span.end;
            }
            count += line.text[cursor..]
                .chars()
                .filter(|c| !c.is_whitespace() && !matches!(c, ':' | '：' | '-' | '|'))
                .count();
            count
        };

        // If a single sensitive token makes up the entire meaningful text on the line, box the full line.
        if spans.len() == 1 && non_sensitive_chars < 2 {
            push_if_distinct(
                &mut out,
                line_rect,
                trimmed.to_string(),
                Some(spans[0].kind),
            );
            continue;
        }

        // Emit tight sub-boxes for each sensitive span plus clickable general boxes for any
        // meaningful non-sensitive surrounding text segments.
        let mut cursor = 0usize;
        for span in &spans {
            if span.start > cursor {
                let seg = &line.text[cursor..span.start];
                let seg_trim = seg.trim();
                if seg_trim.chars().count() >= 2
                    && let Some(sub_rect) =
                        slice_line_bounds(line, line_rect, cursor, span.start, img_w, img_h)
                {
                    push_if_distinct(&mut out, sub_rect, seg_trim.to_string(), None);
                }
            }

            let tok = line.text[span.start..span.end].trim();
            if !tok.is_empty()
                && let Some(sub_rect) =
                    slice_line_bounds(line, line_rect, span.start, span.end, img_w, img_h)
            {
                push_if_distinct(&mut out, sub_rect, tok.to_string(), Some(span.kind));
            }
            cursor = span.end;
        }

        if cursor < line.text.len() {
            let tail = &line.text[cursor..];
            let tail_trim = tail.trim();
            if tail_trim.chars().count() >= 2
                && let Some(sub_rect) =
                    slice_line_bounds(line, line_rect, cursor, line.text.len(), img_w, img_h)
            {
                push_if_distinct(&mut out, sub_rect, tail_trim.to_string(), None);
            }
        }
    }

    for (idx, item) in out.iter_mut().enumerate() {
        item.id = idx;
    }
    out
}

/// Converts a selection-local candidate box into padded virtual-desktop pixel coordinates
/// `(x0, y0, x1, y1)` suitable for `AnnotationKind::Mosaic`.
pub fn padded_mosaic_rect_virtual(
    box_bounds: Rect,
    sel_origin_x: f32,
    sel_origin_y: f32,
    sel_w: f32,
    sel_h: f32,
    pad_px: f32,
) -> (f32, f32, f32, f32) {
    let pad = pad_px.max(0.0);
    let x0 = (box_bounds.left() - pad).clamp(0.0, sel_w.max(1.0));
    let y0 = (box_bounds.top() - pad).clamp(0.0, sel_h.max(1.0));
    let x1 = (box_bounds.right() + pad).clamp(x0 + 2.0, sel_w.max(x0 + 2.0));
    let y1 = (box_bounds.bottom() + pad).clamp(y0 + 2.0, sel_h.max(y0 + 2.0));
    (
        sel_origin_x + x0,
        sel_origin_y + y0,
        sel_origin_x + x1,
        sel_origin_y + y1,
    )
}

/// Hit-tests selection-local pixel point `(local_x, local_y)` against smart-mosaic candidate
/// boxes, preferring sensitive boxes and smaller tighter boxes when two candidates sit adjacent.
pub fn hit_test_smart_box(
    boxes: &[SmartMosaicBox],
    local_x: f32,
    local_y: f32,
    margin_px: f32,
) -> Option<usize> {
    let m = margin_px.max(0.0);
    let mut best: Option<(usize, bool, f32)> = None;
    for (idx, b) in boxes.iter().enumerate() {
        let r = b.bounds;
        if local_x >= r.left() - m
            && local_x <= r.right() + m
            && local_y >= r.top() - m
            && local_y <= r.bottom() + m
        {
            let area = (r.size.width * r.size.height).max(1.0);
            let is_sens = b.sensitive.is_some();
            let replace = match best {
                None => true,
                Some((_, best_sens, best_area)) => {
                    (is_sens && !best_sens) || (is_sens == best_sens && area < best_area)
                }
            };
            if replace {
                best = Some((idx, is_sens, area));
            }
        }
    }
    best.map(|(idx, _, _)| idx)
}

fn clamp_rect_to_image(r: Rect, img_w: f32, img_h: f32) -> Option<Rect> {
    let x0 = r.left().clamp(0.0, img_w);
    let y0 = r.top().clamp(0.0, img_h);
    let x1 = r.right().clamp(0.0, img_w);
    let y1 = r.bottom().clamp(0.0, img_h);
    let w = x1 - x0;
    let h = y1 - y0;
    if w >= 4.0 && h >= 4.0 {
        Some(Rect::new(x0, y0, w, h))
    } else {
        None
    }
}

fn push_if_distinct(
    out: &mut Vec<SmartMosaicBox>,
    bounds: Rect,
    text: String,
    sensitive: Option<SensitiveKind>,
) {
    for existing in out.iter_mut() {
        if rect_iou(existing.bounds, bounds) > 0.85 {
            if existing.sensitive.is_none() && sensitive.is_some() {
                existing.sensitive = sensitive;
                existing.bounds = bounds;
                existing.text = text;
            }
            return;
        }
    }
    out.push(SmartMosaicBox {
        id: 0,
        bounds,
        text,
        sensitive,
    });
}

fn rect_iou(a: Rect, b: Rect) -> f32 {
    let ix0 = a.left().max(b.left());
    let iy0 = a.top().max(b.top());
    let ix1 = a.right().min(b.right());
    let iy1 = a.bottom().min(b.bottom());
    let iw = (ix1 - ix0).max(0.0);
    let ih = (iy1 - iy0).max(0.0);
    let inter = iw * ih;
    if inter <= 0.0 {
        return 0.0;
    }
    let union = (a.size.width * a.size.height) + (b.size.width * b.size.height) - inter;
    if union <= 0.0 { 0.0 } else { inter / union }
}

fn display_width_weight(s: &str) -> f32 {
    s.chars()
        .map(|c| {
            if c.is_ascii_whitespace() {
                0.45
            } else if c.is_ascii() {
                0.62
            } else {
                1.05
            }
        })
        .sum()
}

fn slice_line_bounds(
    line: &OcrLine,
    line_rect: Rect,
    byte_start: usize,
    byte_end: usize,
    img_w: f32,
    img_h: f32,
) -> Option<Rect> {
    let slice_trim = line.text[byte_start..byte_end].trim();
    if slice_trim.is_empty() {
        return None;
    }

    // Prefer exact word bounding boxes (available on Windows OCR) when words cleanly cover the span.
    if line.words.len() > 1
        && let Some(word_rect) = match_words_union_rect(line, slice_trim)
        && let Some(clamped) = clamp_rect_to_image(word_rect, img_w, img_h)
    {
        return Some(clamped);
    }

    // Fallback: proportional display-width projection along the line's horizontal span.
    let leading_trim = line.text[byte_start..byte_end]
        .len()
        .saturating_sub(line.text[byte_start..byte_end].trim_start().len());
    let trailing_trim = line.text[byte_start..byte_end]
        .len()
        .saturating_sub(line.text[byte_start..byte_end].trim_end().len());
    let eff_start = (byte_start + leading_trim).min(byte_end);
    let eff_end = byte_end.saturating_sub(trailing_trim).max(eff_start);

    let total_w = display_width_weight(&line.text).max(0.01);
    let prefix_w = display_width_weight(&line.text[..eff_start]);
    let span_w = display_width_weight(&line.text[eff_start..eff_end]);
    let t0 = (prefix_w / total_w).clamp(0.0, 0.98);
    let t1 = ((prefix_w + span_w) / total_w).clamp(t0 + 0.02, 1.0);
    let sub = Rect::new(
        line_rect.origin.x + line_rect.size.width * t0,
        line_rect.origin.y,
        (line_rect.size.width * (t1 - t0)).max(8.0),
        line_rect.size.height,
    );
    clamp_rect_to_image(sub, img_w, img_h)
}

fn match_words_union_rect(line: &OcrLine, target_trim: &str) -> Option<Rect> {
    let needle: String = target_trim.chars().filter(|c| !c.is_whitespace()).collect();
    if needle.is_empty() {
        return None;
    }

    let mut acc = String::new();
    let mut word_ranges: Vec<(usize, usize, Rect)> = Vec::with_capacity(line.words.len());
    for w in &line.words {
        let cleaned: String = w.text.chars().filter(|c| !c.is_whitespace()).collect();
        if cleaned.is_empty() {
            continue;
        }
        let s = acc.len();
        acc.push_str(&cleaned);
        let e = acc.len();
        word_ranges.push((s, e, w.bounds));
    }

    let pos = acc.find(&needle)?;
    let end_pos = pos + needle.len();
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for (ws, we, b) in word_ranges {
        if we > pos && ws < end_pos {
            min_x = min_x.min(b.left());
            min_y = min_y.min(b.top());
            max_x = max_x.max(b.right());
            max_y = max_y.max(b.bottom());
        }
    }
    if min_x.is_finite() && max_x > min_x && max_y > min_y {
        Some(Rect::new(min_x, min_y, max_x - min_x, max_y - min_y))
    } else {
        None
    }
}

fn detect_sensitive_spans(text: &str) -> Vec<SensitiveSpan> {
    let mut raw: Vec<SensitiveSpan> = Vec::new();
    find_secret_keys(text, &mut raw);
    find_urls(text, &mut raw);
    find_emails(text, &mut raw);
    find_id_cards(text, &mut raw);
    find_bank_cards(text, &mut raw);
    find_phones(text, &mut raw);
    find_ipv4s(text, &mut raw);

    // Sort by start offset ascending, then longer / higher-priority spans first, and drop overlaps.
    raw.sort_by(|a, b| {
        a.start
            .cmp(&b.start)
            .then_with(|| (b.end - b.start).cmp(&(a.end - a.start)))
            .then_with(|| kind_priority(a.kind).cmp(&kind_priority(b.kind)))
    });

    let mut merged: Vec<SensitiveSpan> = Vec::new();
    for span in raw {
        if let Some(last) = merged.last()
            && span.start < last.end
        {
            continue;
        }
        merged.push(span);
    }
    merged
}

fn kind_priority(k: SensitiveKind) -> u8 {
    match k {
        SensitiveKind::SecretKey => 0,
        SensitiveKind::Email => 1,
        SensitiveKind::Url => 2,
        SensitiveKind::IdCard => 3,
        SensitiveKind::BankCard => 4,
        SensitiveKind::Phone => 5,
        SensitiveKind::IpAddress => 6,
    }
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+' | b'/' | b'=')
}

fn is_boundary_before(bytes: &[u8], idx: usize) -> bool {
    idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric()
}

fn is_boundary_after(bytes: &[u8], idx: usize) -> bool {
    idx >= bytes.len() || !bytes[idx].is_ascii_alphanumeric()
}

fn find_secret_keys(text: &str, out: &mut Vec<SensitiveSpan>) {
    let bytes = text.as_bytes();
    const PREFIXES: &[&str] = &[
        "sk-proj-",
        "sk-ant-",
        "sk-live-",
        "sk-test-",
        "sk-",
        "sk_live_",
        "sk_test_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "AKIA",
        "AIza",
        "xoxb-",
        "xoxp-",
        "eyJhbGci",
    ];
    for prefix in PREFIXES {
        let mut search = 0usize;
        while let Some(rel) = text[search..].find(prefix) {
            let start = search + rel;
            let mut end = start + prefix.len();
            while end < bytes.len() && is_token_char(bytes[end]) {
                end += 1;
            }
            if is_boundary_before(bytes, start) && (end - start) >= prefix.len() + 10 {
                out.push(SensitiveSpan {
                    start,
                    end,
                    kind: SensitiveKind::SecretKey,
                });
            }
            search = end.max(start + 1);
        }
    }

    // Key-value secrets such as `password=xxxx`, `api_key: xxxx`, `token=xxxx`, `Bearer xxxx`.
    let lower = text.to_ascii_lowercase();
    const KV_KEYS: &[&str] = &[
        "password", "passwd", "api_key", "apikey", "secret", "token", "bearer",
    ];
    for kw in KV_KEYS {
        let mut search = 0usize;
        while let Some(rel) = lower[search..].find(kw) {
            let start = search + rel;
            let after_kw = start + kw.len();
            if is_boundary_before(bytes, start) && after_kw < bytes.len() {
                let mut i = after_kw;
                while i < bytes.len() && bytes[i] == b' ' {
                    i += 1;
                }
                let has_sep = if *kw == "bearer" {
                    i > after_kw
                } else if i < bytes.len() && matches!(bytes[i], b'=' | b':') {
                    i += 1;
                    while i < bytes.len() && matches!(bytes[i], b' ' | b'"' | b'\'') {
                        i += 1;
                    }
                    true
                } else {
                    false
                };
                if has_sep && i < bytes.len() {
                    let val_start = i;
                    while i < bytes.len()
                        && !bytes[i].is_ascii_whitespace()
                        && !matches!(bytes[i], b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}')
                    {
                        i += 1;
                    }
                    if i >= val_start + 6 {
                        out.push(SensitiveSpan {
                            start: val_start,
                            end: i,
                            kind: SensitiveKind::SecretKey,
                        });
                    }
                }
            }
            search = after_kw.max(start + 1);
        }
    }
}

fn find_urls(text: &str, out: &mut Vec<SensitiveSpan>) {
    let bytes = text.as_bytes();
    for scheme in ["https://", "http://"] {
        let mut search = 0usize;
        while let Some(rel) = text[search..].find(scheme) {
            let start = search + rel;
            let mut end = start + scheme.len();
            while end < bytes.len()
                && !bytes[end].is_ascii_whitespace()
                && !matches!(bytes[end], b'"' | b'\'' | b'<' | b'>' | b')' | b']')
            {
                end += 1;
            }
            while end > start + scheme.len() && matches!(bytes[end - 1], b'.' | b',' | b';' | b':')
            {
                end -= 1;
            }
            let host = &text[start + scheme.len()..end];
            if host.contains('.') && host.len() >= 4 {
                out.push(SensitiveSpan {
                    start,
                    end,
                    kind: SensitiveKind::Url,
                });
            }
            search = end.max(start + 1);
        }
    }
}

fn find_emails(text: &str, out: &mut Vec<SensitiveSpan>) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let mut start = i;
            while start > 0
                && (bytes[start - 1].is_ascii_alphanumeric()
                    || matches!(bytes[start - 1], b'.' | b'_' | b'%' | b'+' | b'-'))
            {
                start -= 1;
            }
            let mut end = i + 1;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'.' | b'-'))
            {
                end += 1;
            }
            while end > i + 1 && bytes[end - 1] == b'.' {
                end -= 1;
            }
            let local = &text[start..i];
            let domain = &text[i + 1..end];
            if !local.is_empty()
                && let Some(dot) = domain.rfind('.')
                && dot > 0
                && domain.len() - dot > 2
                && domain[dot + 1..].bytes().all(|b| b.is_ascii_alphabetic())
            {
                out.push(SensitiveSpan {
                    start,
                    end,
                    kind: SensitiveKind::Email,
                });
                i = end;
                continue;
            }
        }
        i += 1;
    }
}

fn find_id_cards(text: &str, out: &mut Vec<SensitiveSpan>) {
    let bytes = text.as_bytes();
    if bytes.len() < 18 {
        return;
    }
    let mut i = 0usize;
    while i + 18 <= bytes.len() {
        if is_boundary_before(bytes, i)
            && is_boundary_after(bytes, i + 18)
            && is_valid_cn_id_card(&bytes[i..i + 18])
        {
            out.push(SensitiveSpan {
                start: i,
                end: i + 18,
                kind: SensitiveKind::IdCard,
            });
            i += 18;
            continue;
        }
        i += 1;
    }
}

fn is_valid_cn_id_card(s: &[u8]) -> bool {
    if s.len() != 18 || !(b'1'..=b'9').contains(&s[0]) {
        return false;
    }
    if !s[..17].iter().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if !(s[17].is_ascii_digit() || matches!(s[17], b'X' | b'x')) {
        return false;
    }
    let year: u32 = ((s[6] - b'0') as u32) * 1000
        + ((s[7] - b'0') as u32) * 100
        + ((s[8] - b'0') as u32) * 10
        + ((s[9] - b'0') as u32);
    let month: u32 = ((s[10] - b'0') as u32) * 10 + ((s[11] - b'0') as u32);
    let day: u32 = ((s[12] - b'0') as u32) * 10 + ((s[13] - b'0') as u32);
    if !(1900..=2099).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return false;
    }
    const WEIGHTS: [u32; 17] = [7, 9, 10, 5, 8, 4, 2, 1, 6, 3, 7, 9, 10, 5, 8, 4, 2];
    const CHECK: [u8; 11] = *b"10X98765432";
    let sum: u32 = s[..17]
        .iter()
        .zip(WEIGHTS)
        .map(|(&b, w)| ((b - b'0') as u32) * w)
        .sum();
    CHECK[(sum % 11) as usize] == s[17].to_ascii_uppercase()
}

fn find_bank_cards(text: &str, out: &mut Vec<SensitiveSpan>) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() && (i == 0 || !bytes[i - 1].is_ascii_digit()) {
            let start = i;
            let mut j = i;
            let mut digits: Vec<u8> = Vec::with_capacity(20);
            let mut last_digit_end = i;
            while j < bytes.len() && digits.len() <= 20 {
                if bytes[j].is_ascii_digit() {
                    digits.push(bytes[j] - b'0');
                    last_digit_end = j + 1;
                    j += 1;
                } else if matches!(bytes[j], b' ' | b'-')
                    && j + 1 < bytes.len()
                    && bytes[j + 1].is_ascii_digit()
                {
                    j += 1;
                } else {
                    break;
                }
            }
            if (16..=19).contains(&digits.len())
                && is_boundary_after(bytes, last_digit_end)
                && luhn_valid(&digits)
            {
                out.push(SensitiveSpan {
                    start,
                    end: last_digit_end,
                    kind: SensitiveKind::BankCard,
                });
                i = last_digit_end;
                continue;
            }
            i = last_digit_end.max(i + 1);
            continue;
        }
        i += 1;
    }
}

fn luhn_valid(digits: &[u8]) -> bool {
    if digits.len() < 12 || digits.iter().all(|&d| d == 0) {
        return false;
    }
    let mut sum = 0u32;
    for (idx, &d) in digits.iter().rev().enumerate() {
        let mut v = d as u32;
        if idx % 2 == 1 {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    sum.is_multiple_of(10)
}

fn find_phones(text: &str, out: &mut Vec<SensitiveSpan>) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let start = i;
        let mut j = i;
        if bytes[j..].starts_with(b"+86") {
            j += 3;
            if j < bytes.len() && matches!(bytes[j], b' ' | b'-') {
                j += 1;
            }
        }
        if j < bytes.len() && bytes[j] == b'1' && (start == 0 || !bytes[start - 1].is_ascii_digit())
        {
            let mut k = j;
            let mut digits = [0u8; 12];
            let mut count = 0usize;
            let mut last_end = j;
            while k < bytes.len() && count < 12 {
                if bytes[k].is_ascii_digit() {
                    digits[count] = bytes[k];
                    count += 1;
                    last_end = k + 1;
                    k += 1;
                } else if matches!(bytes[k], b'-' | b' ')
                    && (count == 3 || count == 7)
                    && k + 1 < bytes.len()
                    && bytes[k + 1].is_ascii_digit()
                {
                    k += 1;
                } else {
                    break;
                }
            }
            if count == 11
                && (b'3'..=b'9').contains(&digits[1])
                && (last_end >= bytes.len() || !bytes[last_end].is_ascii_digit())
            {
                out.push(SensitiveSpan {
                    start,
                    end: last_end,
                    kind: SensitiveKind::Phone,
                });
                i = last_end;
                continue;
            }
        }
        i += 1;
    }
}

fn find_ipv4s(text: &str, out: &mut Vec<SensitiveSpan>) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit()
            && (i == 0 || (!bytes[i - 1].is_ascii_digit() && bytes[i - 1] != b'.'))
        {
            let start = i;
            let mut j = i;
            let mut octets = 0usize;
            let mut valid = true;
            while octets < 4 {
                let oct_start = j;
                while j < bytes.len() && bytes[j].is_ascii_digit() && j - oct_start < 4 {
                    j += 1;
                }
                let len = j - oct_start;
                if len == 0 || len > 3 {
                    valid = false;
                    break;
                }
                if text[oct_start..j].parse::<u16>().is_ok_and(|v| v <= 255) {
                    octets += 1;
                } else {
                    valid = false;
                    break;
                }
                if octets < 4 {
                    if j < bytes.len() && bytes[j] == b'.' {
                        j += 1;
                    } else {
                        valid = false;
                        break;
                    }
                }
            }
            if valid
                && octets == 4
                && (j >= bytes.len() || (!bytes[j].is_ascii_digit() && bytes[j] != b'.'))
            {
                out.push(SensitiveSpan {
                    start,
                    end: j,
                    kind: SensitiveKind::IpAddress,
                });
                i = j;
                continue;
            }
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::{OcrLine, OcrWord};

    #[test]
    fn detects_all_sensitive_kinds_and_splits_surrounding_text() {
        let ocr = OcrResult::from_lines(
            "test",
            vec![
                OcrLine {
                    text: "联系电话 138-1234-5678".into(),
                    bounds: Rect::new(10.0, 10.0, 260.0, 24.0),
                    words: vec![
                        OcrWord {
                            text: "联系电话".into(),
                            bounds: Rect::new(10.0, 10.0, 90.0, 24.0),
                        },
                        OcrWord {
                            text: "138-1234-5678".into(),
                            bounds: Rect::new(110.0, 10.0, 160.0, 24.0),
                        },
                    ],
                },
                OcrLine {
                    text: "邮箱 alice.dev@example.com".into(),
                    bounds: Rect::new(10.0, 44.0, 280.0, 24.0),
                    words: vec![],
                },
                OcrLine {
                    text: "普通文本一行".into(),
                    bounds: Rect::new(10.0, 78.0, 140.0, 24.0),
                    words: vec![],
                },
                OcrLine {
                    text: "sk-proj-1234567890abcdef".into(),
                    bounds: Rect::new(10.0, 112.0, 240.0, 24.0),
                    words: vec![],
                },
                OcrLine {
                    text: "服务器 192.168.1.42 上线".into(),
                    bounds: Rect::new(10.0, 146.0, 240.0, 24.0),
                    words: vec![],
                },
                OcrLine {
                    text: "11010519491231002X".into(),
                    bounds: Rect::new(10.0, 180.0, 220.0, 24.0),
                    words: vec![],
                },
                OcrLine {
                    text: "卡号 4532 0151 1283 0366".into(),
                    bounds: Rect::new(10.0, 214.0, 260.0, 24.0),
                    words: vec![],
                },
                OcrLine {
                    text: "访问 https://secret.example.com/reset?t=1".into(),
                    bounds: Rect::new(10.0, 248.0, 320.0, 24.0),
                    words: vec![],
                },
            ],
        );

        let boxes = build_smart_mosaic_boxes(&ocr, 400, 320);

        let phone = boxes
            .iter()
            .find(|b| b.sensitive == Some(SensitiveKind::Phone))
            .expect("should detect phone");
        assert_eq!(phone.text, "138-1234-5678");
        // Word-aligned bounds used directly from Windows-style OcrWord!
        assert!((phone.bounds.origin.x - 110.0).abs() < 0.5);

        assert!(boxes.iter().any(
            |b| b.sensitive == Some(SensitiveKind::Email) && b.text == "alice.dev@example.com"
        ));
        assert!(
            boxes
                .iter()
                .any(|b| b.sensitive.is_none() && b.text == "普通文本一行")
        );
        assert!(
            boxes
                .iter()
                .any(|b| b.sensitive == Some(SensitiveKind::SecretKey))
        );
        assert!(
            boxes
                .iter()
                .any(|b| b.sensitive == Some(SensitiveKind::IpAddress) && b.text == "192.168.1.42")
        );
        assert!(
            boxes
                .iter()
                .any(|b| b.sensitive == Some(SensitiveKind::IdCard))
        );
        assert!(
            boxes
                .iter()
                .any(|b| b.sensitive == Some(SensitiveKind::BankCard))
        );
        assert!(
            boxes
                .iter()
                .any(|b| b.sensitive == Some(SensitiveKind::Url))
        );
    }

    #[test]
    fn padded_rect_clamps_to_selection_and_hit_test_prefers_sensitive() {
        let boxes = vec![
            SmartMosaicBox {
                id: 0,
                bounds: Rect::new(0.0, 0.0, 200.0, 24.0),
                text: "wide".into(),
                sensitive: None,
            },
            SmartMosaicBox {
                id: 1,
                bounds: Rect::new(100.0, 0.0, 90.0, 24.0),
                text: "13800138000".into(),
                sensitive: Some(SensitiveKind::Phone),
            },
        ];
        assert_eq!(hit_test_smart_box(&boxes, 130.0, 12.0, 2.0), Some(1));
        assert_eq!(hit_test_smart_box(&boxes, 20.0, 12.0, 2.0), Some(0));
        assert_eq!(hit_test_smart_box(&boxes, 250.0, 12.0, 2.0), None);

        let (x0, y0, x1, y1) = padded_mosaic_rect_virtual(
            Rect::new(1.0, 1.0, 50.0, 20.0),
            100.0,
            200.0,
            60.0,
            30.0,
            4.0,
        );
        assert_eq!((x0, y0, x1, y1), (100.0, 200.0, 155.0, 225.0));
    }
}
