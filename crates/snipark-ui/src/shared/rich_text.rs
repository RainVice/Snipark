use std::ops::Range;

use gpui::{
    FontStyle, FontWeight, HighlightStyle, Hsla, SharedString, StrikethroughStyle, StyledText,
    UnderlineStyle, px, rgb, rgba,
};
use snipark_domain::{CodeLanguage, TokenKind, tokenize_code};

const MAX_RICH_TEXT_CHARS: usize = 12_000;
const WCAG_MIN_CONTRAST: f32 = 4.5;
const GLASS_SURFACE_LUMA_LIGHT: f32 = 0.78;
const GLASS_SURFACE_LUMA_DARK: f32 = 0.05;

#[derive(Debug, Clone)]
pub struct ParsedRichText {
    pub text: String,
    pub highlights: Vec<(Range<usize>, HighlightStyle)>,
    pub font_families: Vec<(Range<usize>, SharedString)>,
}

impl ParsedRichText {
    pub fn into_styled_text(self) -> StyledText {
        let mut st = StyledText::new(self.text);
        if !self.highlights.is_empty() {
            st = st.with_highlights(self.highlights);
        }
        if !self.font_families.is_empty() {
            st = st.with_font_family_overrides(self.font_families);
        }
        st
    }
}

/// Attempts to parse rich styled text (HTML preferred, RTF fallback) into GPUI `StyledText` runs
/// preserving bold, italic, underline, strikethrough, colors, highlight backgrounds, and monospace
/// code formatting (including IDE syntax-highlighted HTML copies).
///
/// Returns `None` when no rich style spans exist so callers fall back cleanly to plain text.
pub fn parse_rich_entry(
    html: Option<&str>,
    rtf: Option<&str>,
    is_dark: bool,
    accent: Hsla,
) -> Option<ParsedRichText> {
    if let Some(raw_html) = html
        && let Some(parsed) = parse_html_rich_text(raw_html, is_dark, accent)
    {
        return Some(parsed);
    }
    if let Some(raw_rtf) = rtf
        && let Some(parsed) = parse_rtf_rich_text(raw_rtf, is_dark)
    {
        return Some(parsed);
    }
    None
}

#[derive(Debug, Clone, Default)]
struct ActiveStyle {
    bold: bool,
    italic: bool,
    underline: bool,
    strikethrough: bool,
    monospace: bool,
    preformatted: bool,
    color: Option<Hsla>,
    bg: Option<Hsla>,
}

impl ActiveStyle {
    fn to_highlight(&self) -> Option<HighlightStyle> {
        if !self.bold
            && !self.italic
            && !self.underline
            && !self.strikethrough
            && self.color.is_none()
            && self.bg.is_none()
        {
            return None;
        }
        Some(HighlightStyle {
            color: self.color,
            font_weight: self.bold.then_some(FontWeight::BOLD),
            font_style: self.italic.then_some(FontStyle::Italic),
            background_color: self.bg,
            underline: self.underline.then_some(UnderlineStyle {
                thickness: px(1.0),
                color: self.color,
                wavy: false,
            }),
            strikethrough: self.strikethrough.then_some(StrikethroughStyle {
                thickness: px(1.0),
                color: self.color,
            }),
            fade_out: None,
        })
    }
}

struct RichBuilder {
    text: String,
    char_count: usize,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    font_families: Vec<(Range<usize>, SharedString)>,
}

impl RichBuilder {
    fn new() -> Self {
        Self {
            text: String::new(),
            char_count: 0,
            highlights: Vec::new(),
            font_families: Vec::new(),
        }
    }

    fn push_text(&mut self, fragment: &str, style: &ActiveStyle) {
        if fragment.is_empty() || self.char_count >= MAX_RICH_TEXT_CHARS {
            return;
        }
        let start = self.text.len();
        for ch in fragment.chars() {
            if self.char_count >= MAX_RICH_TEXT_CHARS {
                break;
            }
            self.text.push(ch);
            self.char_count += 1;
        }
        let end = self.text.len();
        if end <= start {
            return;
        }

        if let Some(hl) = style.to_highlight() {
            push_merged_span(&mut self.highlights, start..end, hl);
        }
        if style.monospace {
            push_merged_span(
                &mut self.font_families,
                start..end,
                SharedString::from("monospace"),
            );
        }
    }

    fn push_newline(&mut self) {
        if self.text.is_empty() || self.char_count >= MAX_RICH_TEXT_CHARS {
            return;
        }
        if !self.text.ends_with("\n\n") {
            self.text.push('\n');
            self.char_count += 1;
        }
    }

    fn finish(mut self) -> Option<ParsedRichText> {
        let trimmed_end = self.text.trim_end().len();
        if trimmed_end == 0 {
            return None;
        }
        self.text.truncate(trimmed_end);

        // Trim leading empty newlines while keeping byte ranges valid
        let leading = self.text.len() - self.text.trim_start_matches('\n').len();
        if leading > 0 {
            self.text.drain(..leading);
        }
        remap_ranges(&mut self.highlights, leading, &self.text);
        remap_ranges(&mut self.font_families, leading, &self.text);

        if self.highlights.is_empty() && self.font_families.is_empty() {
            return None;
        }

        Some(ParsedRichText {
            text: self.text,
            highlights: self.highlights,
            font_families: self.font_families,
        })
    }
}

fn push_merged_span<T: PartialEq>(
    spans: &mut Vec<(Range<usize>, T)>,
    range: Range<usize>,
    value: T,
) {
    if let Some((prev_range, prev_val)) = spans.last_mut()
        && prev_range.end == range.start
        && *prev_val == value
    {
        prev_range.end = range.end;
    } else {
        spans.push((range, value));
    }
}

fn remap_ranges<T>(spans: &mut Vec<(Range<usize>, T)>, leading: usize, text: &str) {
    let len = text.len();
    spans.retain_mut(|(r, _)| {
        r.start = r.start.saturating_sub(leading);
        r.end = r.end.saturating_sub(leading).min(len);
        r.start < r.end && text.is_char_boundary(r.start) && text.is_char_boundary(r.end)
    });
}

fn extract_html_fragment(raw: &str) -> &str {
    // Strip Windows CF_HTML clipboard wrapper if present
    if let (Some(s), Some(e)) = (
        raw.find("<!--StartFragment-->"),
        raw.find("<!--EndFragment-->"),
    ) {
        let start = s + "<!--StartFragment-->".len();
        if start < e {
            return &raw[start..e];
        }
    }
    if raw.starts_with("Version:")
        && let Some(idx) = raw.find('<')
    {
        return &raw[idx..];
    }
    raw
}

fn parse_html_rich_text(raw: &str, is_dark: bool, accent: Hsla) -> Option<ParsedRichText> {
    let frag = extract_html_fragment(raw);
    let mut builder = RichBuilder::new();
    let mut stack: Vec<(String, ActiveStyle)> = vec![(String::new(), ActiveStyle::default())];
    let mut skip_tag: Option<String> = None;

    let bytes = frag.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() && builder.char_count < MAX_RICH_TEXT_CHARS {
        if bytes[i] == b'<' {
            // Skip HTML comments
            if frag[i..].starts_with("<!--") {
                if let Some(end) = frag[i + 4..].find("-->") {
                    i += 4 + end + 3;
                    continue;
                }
                break;
            }
            let Some(rel_close) = frag[i + 1..].find('>') else {
                break;
            };
            let tag_inner = frag[i + 1..i + 1 + rel_close].trim();
            i += rel_close + 2;

            if tag_inner.is_empty() || tag_inner.starts_with('!') || tag_inner.starts_with('?') {
                continue;
            }

            let is_closing = tag_inner.starts_with('/');
            let self_closing = tag_inner.ends_with('/');
            let body = tag_inner
                .trim_start_matches('/')
                .trim_end_matches('/')
                .trim();
            let mut split = body.splitn(2, |c: char| c.is_whitespace());
            let tag_name = split.next().unwrap_or("").to_ascii_lowercase();
            let attrs = split.next().unwrap_or("");

            if let Some(ref skipping) = skip_tag {
                if is_closing && &tag_name == skipping {
                    skip_tag = None;
                }
                continue;
            }

            if !is_closing && matches!(tag_name.as_str(), "style" | "script" | "head" | "title") {
                if !self_closing {
                    skip_tag = Some(tag_name);
                }
                continue;
            }

            if tag_name == "br" {
                builder.push_newline();
                continue;
            }

            if is_closing {
                if matches!(
                    tag_name.as_str(),
                    "p" | "div"
                        | "li"
                        | "tr"
                        | "pre"
                        | "blockquote"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                ) {
                    builder.push_newline();
                }
                if let Some(pos) = stack.iter().rposition(|(t, _)| t == &tag_name)
                    && pos > 0
                {
                    stack.truncate(pos);
                }
                continue;
            }

            let mut next = stack.last().map(|(_, s)| s.clone()).unwrap_or_default();

            match tag_name.as_str() {
                "b" | "strong" => next.bold = true,
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    builder.push_newline();
                    next.bold = true;
                    if next.color.is_none() && matches!(tag_name.as_str(), "h1" | "h2") {
                        next.color = Some(accent);
                    }
                }
                "i" | "em" => next.italic = true,
                "u" | "ins" => next.underline = true,
                "s" | "del" | "strike" => next.strikethrough = true,
                "pre" => {
                    builder.push_newline();
                    next.monospace = true;
                    next.preformatted = true;
                }
                "code" | "kbd" | "samp" => {
                    next.monospace = true;
                    if next.bg.is_none() {
                        next.bg = Some(if is_dark {
                            rgba(0xFFFFFF1E).into()
                        } else {
                            rgba(0x0F172A14).into()
                        });
                    }
                }
                "mark" => {
                    next.bg = Some(if is_dark {
                        rgba(0xFACC1548).into()
                    } else {
                        rgba(0xFEF08AD8).into()
                    });
                }
                "a" => {
                    next.underline = true;
                    if next.color.is_none() {
                        next.color = Some(accent);
                    }
                }
                "li" => {
                    builder.push_newline();
                    builder.push_text("• ", &next);
                }
                "p" | "div" | "blockquote" | "tr"
                    if !builder.text.is_empty() && !builder.text.ends_with('\n') =>
                {
                    builder.push_newline();
                }
                _ => {}
            }

            if let Some(style_attr) = extract_attr(attrs, "style") {
                apply_inline_css(&mut next, style_attr, is_dark);
            }
            if tag_name == "font"
                && let Some(c_attr) = extract_attr(attrs, "color")
                && let Some(hsla) = parse_css_color(c_attr, is_dark, false)
            {
                next.color = Some(hsla);
            }

            if !self_closing
                && !matches!(tag_name.as_str(), "img" | "hr" | "input" | "meta" | "link")
            {
                stack.push((tag_name, next));
            }
        } else {
            let next_lt = frag[i..].find('<').map_or(bytes.len(), |rel| i + rel);
            let raw_text = &frag[i..next_lt];
            i = next_lt;
            if skip_tag.is_some() {
                continue;
            }
            let cur_style = stack.last().map(|(_, s)| s).cloned().unwrap_or_default();
            let decoded = decode_html_entities(raw_text);
            if cur_style.preformatted {
                builder.push_text(&decoded, &cur_style);
            } else {
                let collapsed = collapse_html_whitespace(
                    &decoded,
                    builder.text.ends_with(['\n', ' ']) || builder.text.is_empty(),
                );
                builder.push_text(&collapsed, &cur_style);
            }
        }
    }

    builder.finish()
}

fn extract_attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let lower = attrs.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find(name) {
        let idx = search_from + rel;
        let before_ok = idx == 0
            || attrs.as_bytes()[idx - 1].is_ascii_whitespace()
            || attrs.as_bytes()[idx - 1] == b';';
        let after_idx = idx + name.len();
        if before_ok && after_idx < attrs.len() {
            let rest = attrs[after_idx..].trim_start();
            if let Some(after_eq) = rest.strip_prefix('=') {
                let val_part = after_eq.trim_start();
                if let Some(stripped) = val_part.strip_prefix('"') {
                    return stripped.split('"').next();
                }
                if let Some(stripped) = val_part.strip_prefix('\'') {
                    return stripped.split('\'').next();
                }
                return val_part.split_whitespace().next();
            }
        }
        search_from = after_idx;
    }
    None
}

fn apply_inline_css(style: &mut ActiveStyle, css: &str, is_dark: bool) {
    for decl in css.split(';') {
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "color" => {
                if let Some(c) = parse_css_color(val, is_dark, false) {
                    style.color = Some(c);
                }
            }
            "background" | "background-color" => {
                if let Some(c) = parse_css_color(val, is_dark, true) {
                    style.bg = Some(c);
                }
            }
            "font-weight" => {
                let vl = val.to_ascii_lowercase();
                if vl == "bold" || vl == "bolder" || vl.parse::<u16>().is_ok_and(|w| w >= 600) {
                    style.bold = true;
                } else if vl == "normal" || vl.parse::<u16>().is_ok_and(|w| w <= 450) {
                    style.bold = false;
                }
            }
            "font-style" => {
                let vl = val.to_ascii_lowercase();
                if vl.contains("italic") || vl.contains("oblique") {
                    style.italic = true;
                } else if vl == "normal" {
                    style.italic = false;
                }
            }
            "text-decoration" | "text-decoration-line" => {
                let vl = val.to_ascii_lowercase();
                if vl.contains("underline") {
                    style.underline = true;
                }
                if vl.contains("line-through") {
                    style.strikethrough = true;
                }
            }
            "font-family" => {
                let vl = val.to_ascii_lowercase();
                if vl.contains("mono")
                    || vl.contains("consolas")
                    || vl.contains("menlo")
                    || vl.contains("courier")
                    || vl.contains("jetbrains")
                    || vl.contains("fira code")
                {
                    style.monospace = true;
                }
            }
            _ => {}
        }
    }
}

/// Parses hex, rgb/rgba, and common CSS named colors, adapting unreadable near-black/near-white
/// foregrounds to WCAG AA (`>= 4.5:1`) and skipping neutral opaque page backgrounds so Liquid Glass remains pristine.
fn parse_css_color(raw: &str, is_dark: bool, is_bg: bool) -> Option<Hsla> {
    let val = raw
        .trim()
        .trim_end_matches("!important")
        .trim()
        .to_ascii_lowercase();
    if val.is_empty()
        || val == "transparent"
        || val == "inherit"
        || val == "initial"
        || val == "none"
    {
        return None;
    }

    let (r, g, b, a) = if let Some(hex) = val.strip_prefix('#') {
        if hex.len() == 3 {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            (r, g, b, 1.0f32)
        } else if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            (r, g, b, 1.0f32)
        } else if hex.len() == 8 {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()? as f32 / 255.0;
            (r, g, b, a)
        } else {
            return None;
        }
    } else if let Some(inner) = val
        .strip_prefix("rgba(")
        .or_else(|| val.strip_prefix("rgb("))
        .and_then(|s| s.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() < 3 {
            return None;
        }
        let r = parts[0].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
        let g = parts[1].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
        let b = parts[2].parse::<f32>().ok()?.clamp(0.0, 255.0) as u8;
        let a = parts
            .get(3)
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        (r, g, b, a)
    } else {
        match val.as_str() {
            "red" => (220, 38, 38, 1.0),
            "blue" => (37, 99, 235, 1.0),
            "green" => (22, 163, 74, 1.0),
            "orange" => (234, 88, 12, 1.0),
            "purple" | "violet" => (124, 58, 237, 1.0),
            "yellow" => (250, 204, 21, 1.0),
            "teal" | "cyan" => (13, 148, 136, 1.0),
            "pink" | "magenta" => (219, 39, 119, 1.0),
            "gray" | "grey" => (100, 116, 139, 1.0),
            "black" => (15, 23, 42, 1.0),
            "white" => (255, 255, 255, 1.0),
            _ => return None,
        }
    };

    adapt_rgba_color(r, g, b, a, is_dark, is_bg)
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn wcag_relative_luminance(rgb: gpui::Rgba) -> f32 {
    0.2126 * srgb_to_linear(rgb.r) + 0.7152 * srgb_to_linear(rgb.g) + 0.0722 * srgb_to_linear(rgb.b)
}

fn wcag_contrast_ratio(l1: f32, l2: f32) -> f32 {
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

fn adapt_rgba_color(r: u8, g: u8, b: u8, a: f32, is_dark: bool, is_bg: bool) -> Option<Hsla> {
    if a < 0.05 {
        return None;
    }

    let luma = (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0;
    let sat = ((r.max(g).max(b) - r.min(g).min(b)) as f32) / 255.0;
    let packed = ((r as u32) << 16) | ((g as u32) << 8) | b as u32;

    if is_bg {
        // Ignore plain white / dark-editor page canvas backgrounds so Liquid Glass shines through!
        if sat < 0.14 && (luma > 0.88 || luma < 0.22) {
            return None;
        }
        let hsla: Hsla = rgb(packed).into();
        return Some(hsla.opacity(if is_dark { 0.34 } else { 0.45 }));
    }

    // Foreground legibility guard against our glass surface theme
    if is_dark && luma < 0.28 && sat < 0.15 {
        return None; // Let default crisp light glass ink handle near-black text on dark glass
    }
    if !is_dark && luma > 0.80 && sat < 0.15 {
        return None; // Let default crisp dark glass ink handle near-white text on light glass
    }

    let surface_luma = if is_dark {
        GLASS_SURFACE_LUMA_DARK
    } else {
        GLASS_SURFACE_LUMA_LIGHT
    };
    let mut hsla: Hsla = rgb(packed).into();
    if wcag_contrast_ratio(wcag_relative_luminance(hsla.to_rgb()), surface_luma)
        >= WCAG_MIN_CONTRAST
    {
        return Some(hsla);
    }

    // Binary-search lightness toward higher contrast while preserving the original hue/saturation
    let mut lo = if is_dark { hsla.l } else { 0.0 };
    let mut hi = if is_dark { 1.0 } else { hsla.l };
    for _ in 0..12 {
        let mid = (lo + hi) * 0.5;
        let candidate = Hsla { l: mid, ..hsla };
        let ratio = wcag_contrast_ratio(wcag_relative_luminance(candidate.to_rgb()), surface_luma);
        if is_dark {
            if ratio >= WCAG_MIN_CONTRAST {
                hi = mid;
            } else {
                lo = mid;
            }
        } else if ratio >= WCAG_MIN_CONTRAST {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hsla.l = if is_dark { hi } else { lo };
    Some(hsla)
}

fn collapse_html_whitespace(input: &str, trim_leading: bool) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_ws = trim_leading;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        if let Some(semi) = rest.find(';').filter(|&p| p <= 10) {
            let ent = &rest[..semi];
            let decoded = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                "nbsp" => Some(' '),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &rest[semi + 1..];
            } else {
                out.push('&');
            }
        } else {
            out.push('&');
        }
    }
    out.push_str(rest);
    out
}

/// Lightweight RTF styled-text extractor handling color tables, bold/italic/underline/strike,
/// paragraph breaks, and Unicode escapes (`\uN`).
fn parse_rtf_rich_text(raw: &str, is_dark: bool) -> Option<ParsedRichText> {
    if !raw.trim_start().starts_with("{\\rtf") {
        return None;
    }
    let colors = parse_rtf_color_table(raw, is_dark);
    let mut builder = RichBuilder::new();
    let mut stack: Vec<ActiveStyle> = vec![ActiveStyle::default()];
    let mut skip_depth: Option<usize> = None;

    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && builder.char_count < MAX_RICH_TEXT_CHARS {
        match bytes[i] {
            b'{' => {
                let top = stack.last().cloned().unwrap_or_default();
                stack.push(top);
                i += 1;
                // Detect ignorable header groups (`{\fonttbl`, `{\colortbl`, `{\stylesheet`, `{\*\...`)
                if skip_depth.is_none() {
                    let ahead = &raw[i..raw.len().min(i + 20)];
                    if ahead.starts_with("\\*")
                        || ahead.starts_with("\\fonttbl")
                        || ahead.starts_with("\\colortbl")
                        || ahead.starts_with("\\stylesheet")
                        || ahead.starts_with("\\info")
                        || ahead.starts_with("\\header")
                    {
                        skip_depth = Some(stack.len());
                    }
                }
            }
            b'}' => {
                if skip_depth == Some(stack.len()) {
                    skip_depth = None;
                }
                if stack.len() > 1 {
                    stack.pop();
                }
                i += 1;
            }
            b'\r' | b'\n' => {
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                let ch = bytes[i];
                if skip_depth.is_some() {
                    if ch.is_ascii_alphabetic() {
                        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        if i < bytes.len() && bytes[i] == b'-' {
                            i += 1;
                        }
                        while i < bytes.len() && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                        if i < bytes.len() && bytes[i] == b' ' {
                            i += 1;
                        }
                    } else {
                        i += 1;
                    }
                    continue;
                }

                match ch {
                    b'\\' | b'{' | b'}' => {
                        let s = [ch];
                        if let Ok(t) = std::str::from_utf8(&s) {
                            let st = stack.last().cloned().unwrap_or_default();
                            builder.push_text(t, &st);
                        }
                        i += 1;
                    }
                    b'\'' if i + 2 < bytes.len() => {
                        if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
                            && let Ok(byte) = u8::from_str_radix(hex_str, 16)
                        {
                            let mut buf = [0u8; 4];
                            let s = (byte as char).encode_utf8(&mut buf);
                            let st = stack.last().cloned().unwrap_or_default();
                            builder.push_text(s, &st);
                        }
                        i += 3;
                    }
                    _ if ch.is_ascii_alphabetic() => {
                        let word_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        let word = &raw[word_start..i];
                        let num_start = i;
                        if i < bytes.len() && bytes[i] == b'-' {
                            i += 1;
                        }
                        while i < bytes.len() && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                        let param: Option<i32> = raw[num_start..i].parse().ok();
                        if i < bytes.len() && bytes[i] == b' ' {
                            i += 1;
                        }

                        if let Some(st) = stack.last_mut() {
                            match word {
                                "b" => st.bold = param != Some(0),
                                "i" => st.italic = param != Some(0),
                                "ul" => st.underline = param != Some(0),
                                "ulnone" => st.underline = false,
                                "strike" => st.strikethrough = param != Some(0),
                                "plain" => {
                                    st.bold = false;
                                    st.italic = false;
                                    st.underline = false;
                                    st.strikethrough = false;
                                    st.color = None;
                                }
                                "cf" => {
                                    if let Some(idx) = param
                                        && idx >= 0
                                    {
                                        st.color = colors.get(idx as usize).copied().flatten();
                                    }
                                }
                                "par" | "line" => builder.push_newline(),
                                "tab" => {
                                    let cur = st.clone();
                                    builder.push_text("    ", &cur);
                                }
                                "u" => {
                                    if let Some(code) = param {
                                        let cp = if code < 0 {
                                            (code + 65536) as u32
                                        } else {
                                            code as u32
                                        };
                                        if let Some(c) = char::from_u32(cp) {
                                            let mut buf = [0u8; 4];
                                            let cur = st.clone();
                                            builder.push_text(c.encode_utf8(&mut buf), &cur);
                                        }
                                        // Skip the RTF ANSI fallback character (`?`) right after `\uN`
                                        if i < bytes.len()
                                            && !matches!(bytes[i], b'\\' | b'{' | b'}')
                                        {
                                            i += 1;
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {
                        i += 1;
                    }
                }
            }
            _ => {
                let start = i;
                while i < bytes.len() && !matches!(bytes[i], b'{' | b'}' | b'\\' | b'\r' | b'\n') {
                    i += 1;
                }
                if skip_depth.is_none() {
                    let st = stack.last().cloned().unwrap_or_default();
                    builder.push_text(&raw[start..i], &st);
                }
            }
        }
    }

    builder.finish()
}

fn parse_rtf_color_table(raw: &str, is_dark: bool) -> Vec<Option<Hsla>> {
    let Some(start) = raw.find("{\\colortbl") else {
        return Vec::new();
    };
    let rest = &raw[start + "{\\colortbl".len()..];
    let Some(end) = rest.find('}') else {
        return Vec::new();
    };
    let table = &rest[..end];
    table
        .split(';')
        .map(|entry| {
            let r = extract_rtf_channel(entry, "\\red")?;
            let g = extract_rtf_channel(entry, "\\green")?;
            let b = extract_rtf_channel(entry, "\\blue")?;
            adapt_rgba_color(r, g, b, 1.0, is_dark, false)
        })
        .collect()
}

fn extract_rtf_channel(entry: &str, tag: &str) -> Option<u8> {
    let idx = entry.find(tag)? + tag.len();
    let digits: String = entry[idx..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u8>().ok()
}

/// Renders syntax-highlighted `StyledText` for detected code/JSON snippets (`E05`),
/// clamping every token color through WCAG AA contrast adaptation for both Light and Dark glass.
pub fn highlight_code_text(text: &str, lang: CodeLanguage, is_dark: bool) -> StyledText {
    let tokens = tokenize_code(text, lang);
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for tok in tokens {
        let color_rgb: Option<(u8, u8, u8)> = match tok.kind {
            TokenKind::Keyword => Some(if is_dark {
                (192, 132, 252)
            } else {
                (124, 58, 237)
            }),
            TokenKind::String => Some(if is_dark {
                (110, 231, 183)
            } else {
                (4, 120, 87)
            }),
            TokenKind::Number => Some(if is_dark {
                (252, 211, 77)
            } else {
                (180, 83, 9)
            }),
            TokenKind::Comment => Some(if is_dark {
                (148, 163, 184)
            } else {
                (100, 116, 139)
            }),
            TokenKind::Key => Some(if is_dark {
                (96, 165, 250)
            } else {
                (29, 78, 216)
            }),
            TokenKind::TypeOrMacro => Some(if is_dark {
                (56, 189, 248)
            } else {
                (3, 105, 161)
            }),
            TokenKind::Punct | TokenKind::Plain => None,
        };
        if let Some((r, g, b)) = color_rgb
            && let Some(hsla) = adapt_rgba_color(r, g, b, 1.0, is_dark, false)
        {
            let hl = HighlightStyle {
                color: Some(hsla),
                font_weight: matches!(tok.kind, TokenKind::Keyword | TokenKind::Key)
                    .then_some(FontWeight::SEMIBOLD),
                font_style: (tok.kind == TokenKind::Comment).then_some(FontStyle::Italic),
                background_color: None,
                underline: None,
                strikethrough: None,
                fade_out: None,
            };
            push_merged_span(&mut highlights, tok.range, hl);
        }
    }
    let mut st = StyledText::new(text.to_string());
    if !highlights.is_empty() {
        st = st.with_highlights(highlights);
    }
    st
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cf_html_with_bold_colors_highlight_and_code() {
        let cf_html = "Version:0.9\r\nStartHTML:0000000090\r\n<html><body><!--StartFragment-->\
            <p>Hello <strong style=\"color:#dc2626\">World</strong> \
            <code style=\"background-color:#fef08a\">Esc</code> &amp; <em>italic</em></p>\
            <!--EndFragment--></body></html>";
        let parsed = parse_rich_entry(Some(cf_html), None, false, rgb(0x2563EB).into())
            .expect("rich html should yield highlights");
        assert_eq!(parsed.text, "Hello World Esc & italic");
        assert!(parsed.highlights.len() >= 3);
        assert_eq!(parsed.font_families.len(), 1);
        let code_range = &parsed.font_families[0].0;
        assert_eq!(&parsed.text[code_range.clone()], "Esc");
        // Verify GPUI StyledText accepts all byte ranges without panicking
        let _ = parsed.into_styled_text();
    }

    #[test]
    fn parses_ide_syntax_highlighted_html_preserving_newlines() {
        let html = "<pre><span style=\"color:#7c3aed\">pub fn</span> <span style=\"color:#1d4ed8\">main</span>() {\n    println!(\"hi\");\n}</pre>";
        let parsed = parse_rich_entry(Some(html), None, true, rgb(0x60A5FA).into())
            .expect("IDE pre HTML should parse");
        assert!(
            parsed
                .text
                .contains("pub fn main() {\n    println!(\"hi\");\n}")
        );
        assert!(!parsed.highlights.is_empty());
        assert!(!parsed.font_families.is_empty());
    }

    #[test]
    fn parses_rtf_bold_and_color_table() {
        let rtf = r"{\rtf1\ansi{\colortbl ;\red220\green38\blue38;}Hello {\b\cf1 Bold Red} world}";
        let parsed = parse_rich_entry(None, Some(rtf), false, rgb(0x2563EB).into())
            .expect("RTF should yield rich highlight");
        assert_eq!(parsed.text, "Hello Bold Red world");
        assert_eq!(parsed.highlights.len(), 1);
        assert_eq!(&parsed.text[parsed.highlights[0].0.clone()], "Bold Red");
    }

    #[test]
    fn plain_unstyled_html_returns_none() {
        let html = "<div>Just plain text without formatting</div>";
        assert!(parse_rich_entry(Some(html), None, false, rgb(0x2563EB).into()).is_none());
    }

    #[test]
    fn clamps_low_contrast_yellow_and_dark_blue_to_wcag_aa() {
        let yellow_light =
            parse_css_color("#facc15", false, false).expect("yellow should adapt on light glass");
        let light_ratio = wcag_contrast_ratio(
            wcag_relative_luminance(yellow_light.to_rgb()),
            GLASS_SURFACE_LUMA_LIGHT,
        );
        assert!(
            light_ratio >= WCAG_MIN_CONTRAST - 0.05,
            "yellow on light glass should clamp to >= 4.5 contrast, got {light_ratio:.2}"
        );

        let dark_blue_dark =
            parse_css_color("#1e3a8a", true, false).expect("dark blue should adapt on dark glass");
        let dark_ratio = wcag_contrast_ratio(
            wcag_relative_luminance(dark_blue_dark.to_rgb()),
            GLASS_SURFACE_LUMA_DARK,
        );
        assert!(
            dark_ratio >= WCAG_MIN_CONTRAST - 0.05,
            "dark blue on dark glass should clamp to >= 4.5 contrast, got {dark_ratio:.2}"
        );
    }

    #[test]
    fn highlights_json_and_rust_code_safely_in_light_and_dark() {
        let json = "{\n  \"name\": \"Snipark\",\n  \"count\": 42,\n  \"ok\": true\n}";
        let _ = highlight_code_text(json, CodeLanguage::Json, false);
        let _ = highlight_code_text(json, CodeLanguage::Json, true);

        let rust = "pub fn 演示() -> bool {\n    // 注释\n    let s = \"hello\";\n    true\n}";
        let _ = highlight_code_text(rust, CodeLanguage::Rust, false);
        let _ = highlight_code_text(rust, CodeLanguage::Rust, true);
    }
}
