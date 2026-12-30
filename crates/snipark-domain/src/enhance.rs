use std::collections::HashSet;
use std::ops::Range;

use chrono::{DateTime, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use pinyin::ToPinyinMulti;

use crate::model::ContentKind;

// ============================================================================
// E05: Color Detection & Format Conversion (HEX / RGB / HSL)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorFormat {
    Hex,
    Rgb,
    Hsl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
    pub source_format: ColorFormat,
}

impl ParsedColor {
    /// Formats as uppercase `#RRGGBB`, or `#RRGGBBAA` when semi-transparent.
    pub fn to_hex(self) -> String {
        if self.a == 255 {
            format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
        }
    }

    /// Formats as `rgb(r, g, b)` or `rgba(r, g, b, a)`.
    pub fn to_rgb_css(self) -> String {
        if self.a == 255 {
            format!("rgb({}, {}, {})", self.r, self.g, self.b)
        } else {
            let alpha = format_alpha(self.a);
            format!("rgba({}, {}, {}, {alpha})", self.r, self.g, self.b)
        }
    }

    /// Formats as `hsl(h, s%, l%)` or `hsla(h, s%, l%, a)`.
    pub fn to_hsl_css(self) -> String {
        let (h, s, l) = rgb_to_hsl(self.r, self.g, self.b);
        if self.a == 255 {
            format!("hsl({h}, {s}%, {l}%)")
        } else {
            let alpha = format_alpha(self.a);
            format!("hsla({h}, {s}%, {l}%, {alpha})")
        }
    }

    /// Returns packed `0xRRGGBBAA` suitable for GPUI `rgba(...)`.
    pub fn to_rgba_u32(self) -> u32 {
        (u32::from(self.r) << 24)
            | (u32::from(self.g) << 16)
            | (u32::from(self.b) << 8)
            | u32::from(self.a)
    }

    /// Returns BT.709 perceived brightness in `[0.0, 1.0]` for choosing dark/light contrast ink.
    pub fn perceived_luma(self) -> f32 {
        (0.2126 * f32::from(self.r) + 0.7152 * f32::from(self.g) + 0.0722 * f32::from(self.b))
            / 255.0
    }
}

fn format_alpha(a: u8) -> String {
    let f = f32::from(a) / 255.0;
    let rounded = (f * 100.0).round() / 100.0;
    let s = format!("{rounded:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Strictly parses standalone HEX (`#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`),
/// `rgb(...)` / `rgba(...)`, or `hsl(...)` / `hsla(...)` color literals.
/// Uncertain or embedded strings return `None` so plain text is never misclassified.
pub fn parse_color(raw: &str) -> Option<ParsedColor> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 64 || s.contains('\n') || s.contains('\r') {
        return None;
    }
    if let Some(hex_body) = s.strip_prefix('#') {
        return parse_hex_color(hex_body);
    }
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .or_else(|| lower.strip_prefix("rgba("))
        .and_then(|v| v.strip_suffix(')'))
    {
        return parse_rgb_fn(inner);
    }
    if let Some(inner) = lower
        .strip_prefix("hsl(")
        .or_else(|| lower.strip_prefix("hsla("))
        .and_then(|v| v.strip_suffix(')'))
    {
        return parse_hsl_fn(inner);
    }
    None
}

fn parse_hex_color(hex: &str) -> Option<ParsedColor> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let (r, g, b, a) = match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            (r, g, b, 255)
        }
        4 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
            (r, g, b, a)
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            (r, g, b, 255)
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            (r, g, b, a)
        }
        _ => return None,
    };
    Some(ParsedColor {
        r,
        g,
        b,
        a,
        source_format: ColorFormat::Hex,
    })
}

fn split_css_channels(inner: &str) -> Option<(Vec<&str>, Option<&str>)> {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((head, alpha)) = trimmed.split_once('/') {
        let parts: Vec<&str> = head
            .split(|c: char| c == ',' || c.is_ascii_whitespace())
            .filter(|t| !t.is_empty())
            .collect();
        let a = alpha.trim();
        if parts.len() == 3 && !a.is_empty() {
            return Some((parts, Some(a)));
        }
        return None;
    }
    let parts: Vec<&str> = if trimmed.contains(',') {
        trimmed.split(',').map(str::trim).collect()
    } else {
        trimmed.split_ascii_whitespace().collect()
    };
    if parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    match parts.len() {
        3 => Some((parts, None)),
        4 => Some((parts[..3].to_vec(), Some(parts[3]))),
        _ => None,
    }
}

fn parse_rgb_channel(tok: &str) -> Option<u8> {
    if let Some(pct) = tok.strip_suffix('%') {
        let v: f32 = pct.trim().parse().ok()?;
        if !(0.0..=100.0).contains(&v) {
            return None;
        }
        Some(((v / 100.0) * 255.0).round().clamp(0.0, 255.0) as u8)
    } else {
        let v: f32 = tok.parse().ok()?;
        if !(0.0..=255.0).contains(&v) {
            return None;
        }
        Some(v.round().clamp(0.0, 255.0) as u8)
    }
}

fn parse_alpha_channel(tok: &str) -> Option<u8> {
    if let Some(pct) = tok.strip_suffix('%') {
        let v: f32 = pct.trim().parse().ok()?;
        if !(0.0..=100.0).contains(&v) {
            return None;
        }
        Some(((v / 100.0) * 255.0).round().clamp(0.0, 255.0) as u8)
    } else {
        let v: f32 = tok.parse().ok()?;
        if !(0.0..=1.0).contains(&v) {
            return None;
        }
        Some((v * 255.0).round().clamp(0.0, 255.0) as u8)
    }
}

fn parse_rgb_fn(inner: &str) -> Option<ParsedColor> {
    let (channels, alpha_tok) = split_css_channels(inner)?;
    let r = parse_rgb_channel(channels[0])?;
    let g = parse_rgb_channel(channels[1])?;
    let b = parse_rgb_channel(channels[2])?;
    let a = match alpha_tok {
        Some(tok) => parse_alpha_channel(tok)?,
        None => 255,
    };
    Some(ParsedColor {
        r,
        g,
        b,
        a,
        source_format: ColorFormat::Rgb,
    })
}

fn parse_hsl_fn(inner: &str) -> Option<ParsedColor> {
    let (channels, alpha_tok) = split_css_channels(inner)?;
    let hue_raw = channels[0]
        .strip_suffix("deg")
        .unwrap_or(channels[0])
        .trim();
    let h_deg: f32 = hue_raw.parse().ok()?;
    if !h_deg.is_finite() {
        return None;
    }
    let s_pct: f32 = channels[1].strip_suffix('%')?.trim().parse().ok()?;
    let l_pct: f32 = channels[2].strip_suffix('%')?.trim().parse().ok()?;
    if !(0.0..=100.0).contains(&s_pct) || !(0.0..=100.0).contains(&l_pct) {
        return None;
    }
    let a = match alpha_tok {
        Some(tok) => parse_alpha_channel(tok)?,
        None => 255,
    };
    let (r, g, b) = hsl_to_rgb(h_deg, s_pct / 100.0, l_pct / 100.0);
    Some(ParsedColor {
        r,
        g,
        b,
        a,
        source_format: ColorFormat::Hsl,
    })
}

fn hsl_to_rgb(h_deg: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let h = h_deg.rem_euclid(360.0) / 360.0;
    if s <= f32::EPSILON {
        let v = (l * 255.0).round().clamp(0.0, 255.0) as u8;
        return (v, v, v);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue2rgb = |mut t: f32| -> f32 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    let r = (hue2rgb(h + 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8;
    let g = (hue2rgb(h) * 255.0).round().clamp(0.0, 255.0) as u8;
    let b = (hue2rgb(h - 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8;
    (r, g, b)
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (u16, u8, u8) {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d <= f32::EPSILON {
        return (0, 0, (l * 100.0).round() as u8);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - rf).abs() <= f32::EPSILON {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() <= f32::EPSILON {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h *= 60.0;
    (
        (h.round() as i32).rem_euclid(360) as u16,
        (s * 100.0).round().clamp(0.0, 100.0) as u8,
        (l * 100.0).round().clamp(0.0, 100.0) as u8,
    )
}

// ============================================================================
// E05: Code Language Detection, Lightweight Tokenizer & JSON Folding
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CodeLanguage {
    Json,
    Rust,
    TypeScript,
    JavaScript,
    Python,
    Sql,
    Html,
    Xml,
    Css,
    Shell,
    Yaml,
    Toml,
    Go,
    CStyle,
}

impl CodeLanguage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Json => "JSON",
            Self::Rust => "Rust",
            Self::TypeScript => "TypeScript",
            Self::JavaScript => "JavaScript",
            Self::Python => "Python",
            Self::Sql => "SQL",
            Self::Html => "HTML",
            Self::Xml => "XML",
            Self::Css => "CSS",
            Self::Shell => "Shell",
            Self::Yaml => "YAML",
            Self::Toml => "TOML",
            Self::Go => "Go",
            Self::CStyle => "C / C++",
        }
    }
}

/// Parses structured JSON objects (`{...}`) or arrays (`[...]`).
/// Plain scalar strings/numbers/booleans return `None`.
pub fn parse_structured_json(raw: &str) -> Option<serde_json::Value> {
    let trimmed = raw.trim();
    if !((trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']')))
    {
        return None;
    }
    serde_json::from_str::<serde_json::Value>(trimmed).ok()
}

/// Formats a `serde_json::Value` with deterministic indentation, collapsing nested objects and
/// arrays deeper than `max_depth` into `{ … N keys }` / `[ … N items ]`.
pub fn format_json_folded(value: &serde_json::Value, max_depth: usize) -> String {
    let mut out = String::new();
    write_json_folded(value, 0, max_depth, &mut out);
    out
}

fn write_json_folded(value: &serde_json::Value, depth: usize, max_depth: usize, out: &mut String) {
    let indent = "  ".repeat(depth);
    let child_indent = "  ".repeat(depth + 1);
    match value {
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            if depth >= max_depth {
                out.push_str(&format!("{{ … {} keys }}", map.len()));
                return;
            }
            out.push_str("{\n");
            let total = map.len();
            for (idx, (k, v)) in map.iter().enumerate() {
                out.push_str(&child_indent);
                if let Ok(encoded_k) = serde_json::to_string(k) {
                    out.push_str(&encoded_k);
                } else {
                    out.push('"');
                    out.push_str(k);
                    out.push('"');
                }
                out.push_str(": ");
                write_json_folded(v, depth + 1, max_depth, out);
                if idx + 1 < total {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&indent);
            out.push('}');
        }
        serde_json::Value::Array(arr) => {
            if arr.is_empty() {
                out.push_str("[]");
                return;
            }
            if depth >= max_depth {
                out.push_str(&format!("[ … {} items ]", arr.len()));
                return;
            }
            out.push_str("[\n");
            let total = arr.len();
            for (idx, item) in arr.iter().enumerate() {
                out.push_str(&child_indent);
                write_json_folded(item, depth + 1, max_depth, out);
                if idx + 1 < total {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&indent);
            out.push(']');
        }
        scalar => {
            if let Ok(encoded) = serde_json::to_string(scalar) {
                out.push_str(&encoded);
            }
        }
    }
}

/// Detects the programming or structured data language when confidence is clear.
/// Returns `None` for uncertain plain text.
pub fn detect_code_language(raw: &str) -> Option<CodeLanguage> {
    let trimmed = raw.trim();
    if trimmed.len() < 4 {
        return None;
    }

    if parse_structured_json(trimmed).is_some() {
        return Some(CodeLanguage::Json);
    }

    if trimmed.starts_with("#!/") {
        let first_line = trimmed.lines().next().unwrap_or("");
        if first_line.contains("python") {
            return Some(CodeLanguage::Python);
        }
        if first_line.contains("node") || first_line.contains("deno") || first_line.contains("bun")
        {
            return Some(CodeLanguage::JavaScript);
        }
        return Some(CodeLanguage::Shell);
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<!doctype html")
        || lower.starts_with("<html")
        || lower.starts_with("<svg")
    {
        return Some(CodeLanguage::Html);
    }
    if lower.starts_with("<?xml") {
        return Some(CodeLanguage::Xml);
    }

    // Rust
    if trimmed.contains("pub fn ")
        || trimmed.contains("fn main(")
        || trimmed.contains("impl ")
        || trimmed.contains("match ") && trimmed.contains("=>")
        || (trimmed.contains("let mut ") && trimmed.contains(';'))
        || (trimmed.contains("use ") && trimmed.contains("::") && trimmed.contains(';'))
    {
        return Some(CodeLanguage::Rust);
    }

    // Go
    if (trimmed.contains("package ") && trimmed.contains("func "))
        || (trimmed.contains("func ") && trimmed.contains(":="))
    {
        return Some(CodeLanguage::Go);
    }

    // C / C++
    if trimmed.contains("#include <") || trimmed.contains("#include \"") {
        return Some(CodeLanguage::CStyle);
    }

    // SQL
    let first_word = trimmed
        .split_ascii_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    if matches!(
        first_word.as_str(),
        "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "CREATE" | "ALTER" | "DROP" | "WITH"
    ) && (lower.contains(" from ")
        || lower.contains(" into ")
        || lower.contains(" table ")
        || lower.contains(" where ")
        || lower.contains(" values "))
    {
        return Some(CodeLanguage::Sql);
    }

    // Python
    if trimmed.lines().any(|l| {
        let t = l.trim_start();
        t.starts_with("def ")
            || t.starts_with("async def ")
            || t.starts_with("from ") && t.contains(" import ")
            || t.starts_with("elif ")
    }) || (trimmed.contains("import ") && trimmed.contains(':') && !trimmed.contains(';'))
    {
        return Some(CodeLanguage::Python);
    }

    // TypeScript vs JavaScript
    let has_ts_markers = trimmed.contains("interface ")
        || trimmed.contains(": string")
        || trimmed.contains(": number")
        || trimmed.contains(": boolean")
        || trimmed.contains("type ") && trimmed.contains(" = {");
    let has_js_markers = trimmed.contains("function ")
        || trimmed.contains("const ")
        || trimmed.contains("export ")
        || trimmed.contains("console.log(")
        || (trimmed.contains("=>") && trimmed.contains('{'));
    if has_ts_markers && (has_js_markers || trimmed.contains("interface ")) {
        return Some(CodeLanguage::TypeScript);
    }
    if has_js_markers {
        return Some(CodeLanguage::JavaScript);
    }

    // HTML / XML tags
    if trimmed.starts_with('<') && trimmed.ends_with('>') && trimmed.contains("</") {
        if lower.contains("<div")
            || lower.contains("<span")
            || lower.contains("<script")
            || lower.contains("<style")
            || lower.contains("<button")
        {
            return Some(CodeLanguage::Html);
        }
        return Some(CodeLanguage::Xml);
    }

    // CSS
    if trimmed.contains('{')
        && trimmed.contains('}')
        && trimmed.contains(':')
        && trimmed.contains(';')
        && (trimmed.contains("color:")
            || trimmed.contains("display:")
            || trimmed.contains("background")
            || trimmed.contains("margin:")
            || trimmed.contains("padding:")
            || trimmed.contains("font-size:"))
    {
        return Some(CodeLanguage::Css);
    }

    // TOML ([section] + key = value)
    let lines: Vec<&str> = trimmed.lines().collect();
    let has_toml_section = lines.iter().any(|l| {
        let t = l.trim();
        t.starts_with('[') && t.ends_with(']') && t.len() >= 3 && !t.contains(',')
    });
    let eq_lines = lines
        .iter()
        .filter(|l| {
            let t = l.trim();
            !t.starts_with('#') && t.contains(" = ")
        })
        .count();
    if has_toml_section && eq_lines >= 1 {
        return Some(CodeLanguage::Toml);
    }

    // Shell commands
    if lines.iter().any(|l| {
        let t = l.trim_start();
        t.starts_with("export ")
            || t.starts_with("curl ")
            || t.starts_with("git ")
            || t.starts_with("cargo ")
            || t.starts_with("docker ")
            || t.starts_with("npm ")
            || t.starts_with("sudo ")
    }) && (trimmed.contains(" | ") || trimmed.contains(" && ") || lines.len() >= 2)
    {
        return Some(CodeLanguage::Shell);
    }

    // YAML (multi-line key: value without braces/semicolons)
    if lines.len() >= 2 && !trimmed.contains('{') && !trimmed.contains(';') {
        let kv_lines = lines
            .iter()
            .filter(|l| {
                let t = l.trim_start();
                if t.is_empty() || t.starts_with('#') || t.starts_with("- ") {
                    return false;
                }
                if let Some((k, _)) = t.split_once(':') {
                    !k.is_empty()
                        && !k.contains(' ')
                        && k.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                } else {
                    false
                }
            })
            .count();
        if kv_lines >= 2 {
            return Some(CodeLanguage::Yaml);
        }
    }

    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Plain,
    Keyword,
    String,
    Number,
    Comment,
    Key,
    TypeOrMacro,
    Punct,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeToken {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

/// Lightweight single-pass lexer producing non-overlapping UTF-8-safe syntax spans.
pub fn tokenize_code(text: &str, lang: CodeLanguage) -> Vec<CodeToken> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut i = 0usize;

    let hash_comments = matches!(
        lang,
        CodeLanguage::Python | CodeLanguage::Shell | CodeLanguage::Yaml | CodeLanguage::Toml
    );
    let slash_comments = matches!(
        lang,
        CodeLanguage::Rust
            | CodeLanguage::TypeScript
            | CodeLanguage::JavaScript
            | CodeLanguage::Go
            | CodeLanguage::CStyle
            | CodeLanguage::Css
    );
    let dash_comments = matches!(lang, CodeLanguage::Sql);

    while i < len {
        let b = bytes[i];

        // Line comments
        if (hash_comments && b == b'#')
            || (slash_comments && i + 1 < len && b == b'/' && bytes[i + 1] == b'/')
            || (dash_comments && i + 1 < len && b == b'-' && bytes[i + 1] == b'-')
        {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            push_token(&mut tokens, start..i, TokenKind::Comment);
            continue;
        }

        // Block comments /* ... */
        if slash_comments && i + 1 < len && b == b'/' && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            push_token(&mut tokens, start..i, TokenKind::Comment);
            continue;
        }

        // Strings ("...", '...', `...`)
        if b == b'"'
            || b == b'\''
            || (b == b'`'
                && matches!(
                    lang,
                    CodeLanguage::JavaScript
                        | CodeLanguage::TypeScript
                        | CodeLanguage::Go
                        | CodeLanguage::Shell
                ))
        {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                if bytes[i] == b'\n' && quote != b'`' {
                    break;
                }
                i += 1;
            }
            let kind = if lang == CodeLanguage::Json && looks_followed_by_colon(bytes, i) {
                TokenKind::Key
            } else {
                TokenKind::String
            };
            push_token(&mut tokens, start..i, kind);
            continue;
        }

        // Numbers (including negative in JSON)
        if b.is_ascii_digit()
            || (b == b'-'
                && lang == CodeLanguage::Json
                && i + 1 < len
                && bytes[i + 1].is_ascii_digit())
        {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric()
                    || matches!(bytes[i], b'.' | b'_' | b'+' | b'-')
                        && !(bytes[i] == b'-' && bytes[i - 1] != b'e' && bytes[i - 1] != b'E'))
            {
                i += 1;
            }
            push_token(&mut tokens, start..i, TokenKind::Number);
            continue;
        }

        // HTML/XML tag names
        if matches!(lang, CodeLanguage::Html | CodeLanguage::Xml) && b == b'<' {
            let start = i;
            i += 1;
            if i < len && (bytes[i] == b'/' || bytes[i] == b'!' || bytes[i] == b'?') {
                i += 1;
            }
            let tag_start = i;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_' | b':'))
            {
                i += 1;
            }
            if i > tag_start {
                push_token(&mut tokens, start..tag_start, TokenKind::Punct);
                push_token(&mut tokens, tag_start..i, TokenKind::Keyword);
            } else {
                push_token(&mut tokens, start..i, TokenKind::Punct);
            }
            continue;
        }

        // Identifiers / Keywords / Keys
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &text[start..i];
            let kind = if is_keyword(lang, word) {
                TokenKind::Keyword
            } else if matches!(
                lang,
                CodeLanguage::Yaml | CodeLanguage::Toml | CodeLanguage::Css
            ) && looks_followed_by_colon(bytes, i)
            {
                TokenKind::Key
            } else if lang == CodeLanguage::Rust && i < len && bytes[i] == b'!' {
                i += 1;
                TokenKind::TypeOrMacro
            } else if word.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                && word.len() >= 2
                && !matches!(lang, CodeLanguage::Sql)
            {
                TokenKind::TypeOrMacro
            } else {
                TokenKind::Plain
            };
            push_token(&mut tokens, start..i, kind);
            continue;
        }

        // Punctuation / UTF-8 non-ASCII characters (advance by exact UTF-8 char length!)
        let ch = text[i..].chars().next().unwrap_or(' ');
        let next_i = i + ch.len_utf8();
        let kind = if matches!(
            b,
            b'{' | b'}' | b'[' | b']' | b'(' | b')' | b':' | b',' | b';'
        ) {
            TokenKind::Punct
        } else {
            TokenKind::Plain
        };
        push_token(&mut tokens, i..next_i, kind);
        i = next_i;
    }

    tokens
}

fn looks_followed_by_colon(bytes: &[u8], mut pos: usize) -> bool {
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
        pos += 1;
    }
    pos < bytes.len() && bytes[pos] == b':'
}

fn push_token(tokens: &mut Vec<CodeToken>, range: Range<usize>, kind: TokenKind) {
    if range.is_empty() {
        return;
    }
    if let Some(last) = tokens.last_mut()
        && last.kind == kind
        && last.range.end == range.start
    {
        last.range.end = range.end;
        return;
    }
    tokens.push(CodeToken { range, kind });
}

fn is_keyword(lang: CodeLanguage, word: &str) -> bool {
    match lang {
        CodeLanguage::Json => matches!(word, "true" | "false" | "null"),
        CodeLanguage::Rust => matches!(
            word,
            "fn" | "pub"
                | "let"
                | "mut"
                | "const"
                | "static"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "for"
                | "while"
                | "loop"
                | "if"
                | "else"
                | "match"
                | "return"
                | "use"
                | "mod"
                | "async"
                | "await"
                | "move"
                | "where"
                | "type"
                | "true"
                | "false"
                | "self"
                | "Self"
                | "crate"
                | "super"
        ),
        CodeLanguage::JavaScript | CodeLanguage::TypeScript => matches!(
            word,
            "function"
                | "const"
                | "let"
                | "var"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "switch"
                | "case"
                | "import"
                | "export"
                | "from"
                | "default"
                | "class"
                | "extends"
                | "new"
                | "async"
                | "await"
                | "try"
                | "catch"
                | "throw"
                | "interface"
                | "type"
                | "enum"
                | "public"
                | "private"
                | "readonly"
                | "true"
                | "false"
                | "null"
                | "undefined"
        ),
        CodeLanguage::Python => matches!(
            word,
            "def"
                | "class"
                | "import"
                | "from"
                | "as"
                | "return"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "in"
                | "while"
                | "with"
                | "try"
                | "except"
                | "finally"
                | "raise"
                | "pass"
                | "break"
                | "continue"
                | "async"
                | "await"
                | "lambda"
                | "yield"
                | "and"
                | "or"
                | "not"
                | "is"
                | "True"
                | "False"
                | "None"
        ),
        CodeLanguage::Sql => {
            let up = word.to_ascii_uppercase();
            matches!(
                up.as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "INSERT"
                    | "INTO"
                    | "VALUES"
                    | "UPDATE"
                    | "SET"
                    | "DELETE"
                    | "CREATE"
                    | "TABLE"
                    | "INDEX"
                    | "ALTER"
                    | "DROP"
                    | "JOIN"
                    | "LEFT"
                    | "RIGHT"
                    | "INNER"
                    | "ON"
                    | "GROUP"
                    | "BY"
                    | "ORDER"
                    | "ASC"
                    | "DESC"
                    | "LIMIT"
                    | "OFFSET"
                    | "AND"
                    | "OR"
                    | "NOT"
                    | "NULL"
                    | "AS"
                    | "DISTINCT"
                    | "HAVING"
                    | "WITH"
            )
        }
        CodeLanguage::Go => matches!(
            word,
            "package"
                | "import"
                | "func"
                | "var"
                | "const"
                | "type"
                | "struct"
                | "interface"
                | "return"
                | "if"
                | "else"
                | "for"
                | "range"
                | "switch"
                | "case"
                | "defer"
                | "go"
                | "chan"
                | "select"
                | "map"
                | "true"
                | "false"
                | "nil"
        ),
        CodeLanguage::CStyle => matches!(
            word,
            "int"
                | "void"
                | "char"
                | "float"
                | "double"
                | "bool"
                | "const"
                | "static"
                | "struct"
                | "class"
                | "enum"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "switch"
                | "case"
                | "namespace"
                | "using"
                | "auto"
                | "nullptr"
                | "true"
                | "false"
        ),
        CodeLanguage::Shell => matches!(
            word,
            "if" | "then"
                | "else"
                | "fi"
                | "for"
                | "in"
                | "do"
                | "done"
                | "while"
                | "case"
                | "esac"
                | "export"
                | "local"
                | "return"
                | "echo"
                | "true"
                | "false"
        ),
        CodeLanguage::Yaml | CodeLanguage::Toml => {
            matches!(word, "true" | "false" | "null" | "yes" | "no")
        }
        CodeLanguage::Html | CodeLanguage::Xml | CodeLanguage::Css => false,
    }
}

// ============================================================================
// E03: Deterministic Text Processing Transforms
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextTransform {
    TrimWhitespace,
    StripNewlines,
    DedupeLines,
    UpperCase,
    LowerCase,
    TitleCase,
    JsonPretty,
    JsonMinify,
    UrlEncode,
    UrlDecode,
    TimestampToDate,
    DateToTimestamp,
}

impl TextTransform {
    pub const ALL: &'static [Self] = &[
        Self::TrimWhitespace,
        Self::StripNewlines,
        Self::DedupeLines,
        Self::UpperCase,
        Self::LowerCase,
        Self::TitleCase,
        Self::JsonPretty,
        Self::JsonMinify,
        Self::UrlEncode,
        Self::UrlDecode,
        Self::TimestampToDate,
        Self::DateToTimestamp,
    ];
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransformError {
    EmptyInput,
    InvalidJson(String),
    InvalidUrlEncoding,
    InvalidTimestamp,
    InvalidDate,
}

/// Applies a pure text transform (`E03`). Invalid inputs return a descriptive `TransformError`
/// so callers preserve the original entry untouched and explain why it failed.
pub fn apply_text_transform(raw: &str, transform: TextTransform) -> Result<String, TransformError> {
    if raw.is_empty() {
        return Err(TransformError::EmptyInput);
    }
    match transform {
        TextTransform::TrimWhitespace => {
            let trimmed = raw
                .lines()
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n");
            Ok(trimmed.trim().to_string())
        }
        TextTransform::StripNewlines => {
            let parts: Vec<&str> = raw
                .split(['\r', '\n'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            Ok(parts.join(" "))
        }
        TextTransform::DedupeLines => {
            let mut seen = HashSet::new();
            let mut out = Vec::new();
            for line in raw.lines() {
                if seen.insert(line) {
                    out.push(line);
                }
            }
            Ok(out.join("\n"))
        }
        TextTransform::UpperCase => Ok(raw.to_uppercase()),
        TextTransform::LowerCase => Ok(raw.to_lowercase()),
        TextTransform::TitleCase => Ok(to_title_case(raw)),
        TextTransform::JsonPretty => {
            let val: serde_json::Value = serde_json::from_str(raw.trim())
                .map_err(|e| TransformError::InvalidJson(e.to_string()))?;
            serde_json::to_string_pretty(&val)
                .map_err(|e| TransformError::InvalidJson(e.to_string()))
        }
        TextTransform::JsonMinify => {
            let val: serde_json::Value = serde_json::from_str(raw.trim())
                .map_err(|e| TransformError::InvalidJson(e.to_string()))?;
            serde_json::to_string(&val).map_err(|e| TransformError::InvalidJson(e.to_string()))
        }
        TextTransform::UrlEncode => Ok(percent_encode_rfc3986(raw)),
        TextTransform::UrlDecode => percent_decode_strict(raw),
        TextTransform::TimestampToDate => parse_unix_timestamp_to_local_str(raw.trim()),
        TextTransform::DateToTimestamp => parse_date_str_to_unix_secs(raw.trim()),
    }
}

fn to_title_case(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut at_word_start = true;
    for ch in raw.chars() {
        if ch.is_alphanumeric() {
            if at_word_start {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                at_word_start = false;
            } else {
                for lo in ch.to_lowercase() {
                    out.push(lo);
                }
            }
        } else {
            out.push(ch);
            at_word_start = true;
        }
    }
    out
}

fn percent_encode_rfc3986(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode_strict(input: &str) -> Result<String, TransformError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(TransformError::InvalidUrlEncoding);
                }
                let hi = hex_val(bytes[i + 1]).ok_or(TransformError::InvalidUrlEncoding)?;
                let lo = hex_val(bytes[i + 2]).ok_or(TransformError::InvalidUrlEncoding)?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| TransformError::InvalidUrlEncoding)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_unix_timestamp_to_local_str(s: &str) -> Result<String, TransformError> {
    let val: i64 = s.parse().map_err(|_| TransformError::InvalidTimestamp)?;
    let dt_utc = if val.abs() >= 100_000_000_000 {
        // Milliseconds (13-digit epoch)
        DateTime::<Utc>::from_timestamp_millis(val).ok_or(TransformError::InvalidTimestamp)?
    } else {
        // Seconds (10-digit epoch)
        DateTime::<Utc>::from_timestamp(val, 0).ok_or(TransformError::InvalidTimestamp)?
    };
    let local = dt_utc.with_timezone(&Local);
    Ok(local.format("%Y-%m-%d %H:%M:%S %:z").to_string())
}

fn parse_date_str_to_unix_secs(s: &str) -> Result<String, TransformError> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok(dt.timestamp().to_string());
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S %:z",
        "%Y-%m-%d %H:%M:%S %z",
        "%Y/%m/%d %H:%M:%S %z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(s, fmt) {
            return Ok(dt.timestamp().to_string());
        }
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y/%m/%d %H:%M",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, fmt) {
            let dt = Local
                .from_local_datetime(&naive)
                .earliest()
                .ok_or(TransformError::InvalidDate)?;
            return Ok(dt.timestamp().to_string());
        }
    }
    for fmt in ["%Y-%m-%d", "%Y/%m/%d"] {
        if let Ok(date) = NaiveDate::parse_from_str(s, fmt) {
            let naive = date.and_time(NaiveTime::MIN);
            let dt = Local
                .from_local_datetime(&naive)
                .earliest()
                .ok_or(TransformError::InvalidDate)?;
            return Ok(dt.timestamp().to_string());
        }
    }
    Err(TransformError::InvalidDate)
}

/// Detects standalone 10-digit (seconds) or 13-digit (milliseconds) Unix timestamps within
/// `1970..=2200` for non-intrusive preview quick conversion hints.
pub fn preview_unix_timestamp_hint(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.len() != 10 && s.len() != 13 {
        return None;
    }
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val: i64 = s.parse().ok()?;
    let secs = if s.len() == 13 { val / 1000 } else { val };
    // Reasonable range: 1970-01-02 .. 2200-01-01
    if !(86_400..=7_258_118_400).contains(&secs) {
        return None;
    }
    parse_unix_timestamp_to_local_str(s).ok()
}

/// Detects whether text contains valid `%XX` URL-encoded bytes that decode cleanly to a different
/// string (used for optional one-click preview decode pill).
pub fn preview_url_decode_hint(raw: &str) -> Option<String> {
    let s = raw.trim();
    if !s.contains('%') || s.len() > 2048 {
        return None;
    }
    let decoded = percent_decode_strict(s).ok()?;
    (decoded != s).then_some(decoded)
}

// ============================================================================
// E04: Structured Search Query Syntax + Pinyin / Initials / Fuzzy Search
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeFilter {
    Text,
    Code,
    Link,
    Image,
    File,
    Color,
}

impl TypeFilter {
    pub fn matches_entry(self, kind: ContentKind, plain_text: Option<&str>) -> bool {
        match self {
            Self::Text => kind == ContentKind::Text,
            Self::Code => kind == ContentKind::Code,
            Self::Link => kind == ContentKind::Link,
            Self::Image => kind == ContentKind::Image,
            Self::File => kind == ContentKind::File,
            Self::Color => plain_text.is_some_and(|t| parse_color(t).is_some()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalDateRange {
    pub start_utc: DateTime<Utc>,
    pub end_utc: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedSearchQuery {
    pub literal_mode: bool,
    pub has_structured_syntax: bool,
    pub app_filters: Vec<String>,
    pub type_filters: Vec<TypeFilter>,
    pub date_filters: Vec<LocalDateRange>,
    pub device_filters: Vec<String>,
    pub tag_filters: Vec<String>,
    pub terms: Vec<String>,
}

/// Quick check used by the search bar UI to show the literal-mode fallback pill whenever the
/// user typed anything that parses as structured search syntax (`app:`, `type:`, `date:`, `device:`, `#tag`).
pub fn query_has_filter_syntax(raw: &str) -> bool {
    parse_search_query_at(raw, false, Local::now()).has_structured_syntax
}

pub fn parse_search_query(raw: &str, literal_mode: bool) -> ParsedSearchQuery {
    parse_search_query_at(raw, literal_mode, Local::now())
}

pub fn parse_search_query_at(
    raw: &str,
    literal_mode: bool,
    now_local: DateTime<Local>,
) -> ParsedSearchQuery {
    let mut parsed = ParsedSearchQuery {
        literal_mode,
        ..ParsedSearchQuery::default()
    };

    if literal_mode {
        for tok in raw.split_whitespace() {
            parsed.terms.push(tok.to_string());
        }
        return parsed;
    }

    for tok in split_query_tokens(raw) {
        if let Some(tag) = tok.strip_prefix('#') {
            let clean = unquote(tag).trim();
            if !clean.is_empty() && parse_color(&tok).is_none() {
                parsed.tag_filters.push(clean.to_string());
                parsed.has_structured_syntax = true;
                continue;
            }
        }

        if let Some((key, val_raw)) = tok.split_once(':') {
            let val = unquote(val_raw).trim();
            if !val.is_empty() {
                match key.to_ascii_lowercase().as_str() {
                    "app" => {
                        parsed.app_filters.push(val.to_string());
                        parsed.has_structured_syntax = true;
                        continue;
                    }
                    "device" => {
                        parsed.device_filters.push(val.to_string());
                        parsed.has_structured_syntax = true;
                        continue;
                    }
                    "type" => {
                        if let Some(tf) = parse_type_filter(val) {
                            parsed.type_filters.push(tf);
                            parsed.has_structured_syntax = true;
                            continue;
                        }
                    }
                    "date" => {
                        if let Some(range) = parse_local_date_filter(val, now_local) {
                            parsed.date_filters.push(range);
                            parsed.has_structured_syntax = true;
                            continue;
                        }
                    }
                    _ => {}
                }
            }
        }

        // Unrecognized or invalid syntax gracefully falls back to plain search term (07-product.md).
        parsed.terms.push(tok);
    }

    parsed
}

fn split_query_tokens(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in raw.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                cur.push(ch);
            }
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            other => cur.push(other),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn unquote(s: &str) -> &str {
    s.strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(s)
}

fn parse_type_filter(val: &str) -> Option<TypeFilter> {
    match val.to_ascii_lowercase().as_str() {
        "text" | "txt" | "文本" => Some(TypeFilter::Text),
        "code" | "代码" => Some(TypeFilter::Code),
        "link" | "url" | "链接" => Some(TypeFilter::Link),
        "image" | "img" | "图片" => Some(TypeFilter::Image),
        "file" | "files" | "文件" => Some(TypeFilter::File),
        "color" | "colour" | "颜色" | "色值" => Some(TypeFilter::Color),
        _ => None,
    }
}

fn local_day_range(date: NaiveDate) -> Option<LocalDateRange> {
    let start_local = Local
        .from_local_datetime(&date.and_time(NaiveTime::MIN))
        .earliest()?;
    let next_day = date.succ_opt()?;
    let end_local = Local
        .from_local_datetime(&next_day.and_time(NaiveTime::MIN))
        .earliest()?;
    Some(LocalDateRange {
        start_utc: start_local.with_timezone(&Utc),
        end_utc: end_local.with_timezone(&Utc),
    })
}

fn parse_local_date_filter(val: &str, now_local: DateTime<Local>) -> Option<LocalDateRange> {
    let today = now_local.date_naive();
    let lower = val.to_ascii_lowercase();
    match lower.as_str() {
        "today" | "今天" => return local_day_range(today),
        "yesterday" | "昨天" => return local_day_range(today - Duration::days(1)),
        "7d" | "week" | "7天" | "本周" => {
            let start = local_day_range(today - Duration::days(6))?.start_utc;
            let end = local_day_range(today)?.end_utc;
            return Some(LocalDateRange {
                start_utc: start,
                end_utc: end,
            });
        }
        "30d" | "month" | "30天" | "本月" => {
            let start = local_day_range(today - Duration::days(29))?.start_utc;
            let end = local_day_range(today)?.end_utc;
            return Some(LocalDateRange {
                start_utc: start,
                end_utc: end,
            });
        }
        _ => {}
    }

    if let Some((a, b)) = lower.split_once("..") {
        let d1 = NaiveDate::parse_from_str(a.trim(), "%Y-%m-%d").ok()?;
        let d2 = NaiveDate::parse_from_str(b.trim(), "%Y-%m-%d").ok()?;
        let (lo, hi) = if d1 <= d2 { (d1, d2) } else { (d2, d1) };
        return Some(LocalDateRange {
            start_utc: local_day_range(lo)?.start_utc,
            end_utc: local_day_range(hi)?.end_utc,
        });
    }

    let exact = NaiveDate::parse_from_str(&lower, "%Y-%m-%d").ok()?;
    local_day_range(exact)
}

/// Matches a single search term against `haystack`:
/// - Always checks direct case-insensitive substring first.
/// - When `!literal_mode`, additionally matches:
///   1. Full Chinese pinyin & pinyin initials (including heteronyms / 多音字)
///   2. Bounded fuzzy subsequence for ASCII terms (length >= 3, e.g. `snprk` -> `Snipark`).
pub fn matches_text_term(haystack: &str, term: &str, literal_mode: bool) -> bool {
    let needle = term.trim().to_lowercase();
    if needle.is_empty() {
        return true;
    }
    if haystack.to_lowercase().contains(&needle) {
        return true;
    }
    if literal_mode {
        return false;
    }

    // Pinyin & initials match only makes sense when needle contains ASCII letters and haystack
    // has non-ASCII CJK characters.
    let needle_ascii_letters: String = needle
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if !needle_ascii_letters.is_empty()
        && !haystack.is_ascii()
        && matches_pinyin_or_initials(haystack, &needle_ascii_letters)
    {
        return true;
    }

    // Bounded fuzzy subsequence match for ASCII queries (length >= 3).
    if needle_ascii_letters.len() >= 3
        && needle_ascii_letters.len() == needle.len()
        && matches_bounded_fuzzy_subsequence(haystack, &needle_ascii_letters)
    {
        return true;
    }

    false
}

/// Matches an ASCII lowercase query against CJK text by checking full pinyin syllables,
/// pinyin initials, and mixed character sequences (with heteronym / 多音字 support).
fn matches_pinyin_or_initials(haystack: &str, needle: &str) -> bool {
    // Cap scanned chars per entry to keep interactive search well under 2ms even on giant pastes.
    const MAX_SCAN_CHARS: usize = 1_600;
    let needle_bytes = needle.as_bytes();
    let m = needle_bytes.len();
    if m == 0 {
        return true;
    }

    // Build compact per-character token candidates:
    // - For CJK chars with pinyin readings: each reading's `plain` AND its `first_letter` (1 byte).
    // - For ASCII alphanumeric chars: the single lowercased char.
    // - Other punctuation/spaces act as ignorable or separator tokens.
    let mut tokens: Vec<Vec<&'static str>> = Vec::new();
    let mut ascii_literals: Vec<u8> = Vec::new();
    let mut is_ascii_flag: Vec<bool> = Vec::new();

    for ch in haystack.chars().take(MAX_SCAN_CHARS) {
        if let Some(multi) = ch.to_pinyin_multi() {
            let mut alts: Vec<&'static str> = Vec::with_capacity(4);
            for py in multi {
                let p = py.plain();
                if !p.is_empty() && !alts.contains(&p) {
                    alts.push(p);
                }
                let fl = py.first_letter();
                if !fl.is_empty() && !alts.contains(&fl) {
                    alts.push(fl);
                }
            }
            if !alts.is_empty() {
                tokens.push(alts);
                ascii_literals.push(0);
                is_ascii_flag.push(false);
            }
        } else if ch.is_ascii_alphanumeric() {
            tokens.push(Vec::new());
            ascii_literals.push(ch.to_ascii_lowercase() as u8);
            is_ascii_flag.push(true);
        }
    }

    // DP across start positions: at each token `idx`, track reachable needle offsets `active`.
    // Because `m` is short (typically <= 32), a boolean slice of length `m + 1` is O(N * m) with
    // zero allocations per character and full heteronym accuracy!
    let mut cur = vec![false; m + 1];
    let mut next = vec![false; m + 1];

    for idx in 0..tokens.len() {
        cur[0] = true; // Can start matching at any character boundary
        next.fill(false);

        if is_ascii_flag[idx] {
            let b = ascii_literals[idx];
            for pos in 0..m {
                if cur[pos] && needle_bytes[pos] == b {
                    if pos + 1 == m {
                        return true;
                    }
                    next[pos + 1] = true;
                }
            }
        } else {
            let alts = &tokens[idx];
            for pos in 0..m {
                if !cur[pos] {
                    continue;
                }
                let rem = &needle_bytes[pos..];
                for alt in alts {
                    let ab = alt.as_bytes();
                    // 1) Exact consumption of this syllable / initial (e.g. "jian" or "j")
                    if rem.starts_with(ab) {
                        let adv = pos + ab.len();
                        if adv == m {
                            return true;
                        }
                        next[adv] = true;
                    } else if ab.starts_with(rem) {
                        // 2) Query ends mid-syllable on the final character (e.g. "jiant" -> "剪贴")
                        return true;
                    }
                }
            }
        }

        std::mem::swap(&mut cur, &mut next);
    }

    false
}

/// Bounded fuzzy subsequence matcher: matches `needle` as an ordered subsequence within a single
/// word or compact window (`span <= needle.len() * 2 + 2`), preventing false matches scattered
/// across unrelated paragraphs.
fn matches_bounded_fuzzy_subsequence(haystack: &str, needle: &str) -> bool {
    const MAX_SCAN_BYTES: usize = 4_096;
    let nb = needle.as_bytes();
    if nb.is_empty() {
        return true;
    }
    let max_span = nb.len() * 2 + 2;
    let lower: String = haystack
        .chars()
        .take(MAX_SCAN_BYTES)
        .flat_map(char::to_lowercase)
        .collect();
    let hb = lower.as_bytes();

    for start in 0..hb.len() {
        if hb[start] != nb[0] {
            continue;
        }
        // Only start fuzzy match on word boundary (start of string, after non-alphanumeric, or camel/underscore)
        if start > 0 && hb[start - 1].is_ascii_alphanumeric() {
            continue;
        }
        let end_limit = (start + max_span).min(hb.len());
        let mut ni = 1usize;
        let mut hi = start + 1;
        while hi < end_limit && ni < nb.len() {
            if hb[hi] == nb[ni] {
                ni += 1;
            }
            hi += 1;
        }
        if ni == nb.len() {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_rgb_hsl_colors_and_converts_without_mutating_original() {
        let hex = parse_color("#2563eb").expect("6-digit hex");
        assert_eq!((hex.r, hex.g, hex.b, hex.a), (37, 99, 235, 255));
        assert_eq!(hex.to_hex(), "#2563EB");
        assert_eq!(hex.to_rgb_css(), "rgb(37, 99, 235)");
        assert!(hex.to_hsl_css().starts_with("hsl(221, "));

        let short_hex = parse_color("#0f8").expect("3-digit hex");
        assert_eq!((short_hex.r, short_hex.g, short_hex.b), (0, 255, 136));

        let rgba = parse_color("rgba(255, 0, 128, 0.5)").expect("rgba");
        assert_eq!(rgba.a, 128);
        assert_eq!(rgba.to_hex(), "#FF008080");

        let modern_rgb = parse_color("rgb(37 99 235 / 50%)").expect("css4 rgb");
        assert_eq!((modern_rgb.r, modern_rgb.g, modern_rgb.b), (37, 99, 235));
        assert_eq!(modern_rgb.a, 128);

        let hsl = parse_color("hsl(120, 100%, 50%)").expect("hsl green");
        assert_eq!((hsl.r, hsl.g, hsl.b), (0, 255, 0));

        // Non-colors must stay None
        assert!(parse_color("hello #2563eb").is_none());
        assert!(parse_color("#12345").is_none());
        assert!(parse_color("rgb(300, 0, 0)").is_none());
        assert!(parse_color("not a color").is_none());
    }

    #[test]
    fn detects_code_languages_and_formats_folded_json() {
        let json_raw = r#"{"user":{"name":"Alice","roles":["admin","dev"]},"ok":true}"#;
        assert_eq!(detect_code_language(json_raw), Some(CodeLanguage::Json));
        let val = parse_structured_json(json_raw).expect("valid json");
        let folded = format_json_folded(&val, 1);
        assert!(folded.contains("\"user\": { … 2 keys }"));
        assert!(folded.contains("\"ok\": true"));

        assert_eq!(
            detect_code_language("pub fn hello(x: i32) -> i32 {\n    x + 1\n}"),
            Some(CodeLanguage::Rust)
        );
        assert_eq!(
            detect_code_language("def greet(name):\n    return f'hi {name}'"),
            Some(CodeLanguage::Python)
        );
        assert_eq!(
            detect_code_language("SELECT id, name FROM entries WHERE pinned = 1;"),
            Some(CodeLanguage::Sql)
        );
        assert_eq!(
            detect_code_language("interface User {\n  id: string;\n}"),
            Some(CodeLanguage::TypeScript)
        );
        // Uncertain plain prose must return None
        assert_eq!(detect_code_language("Meet me at 5pm for coffee."), None);
    }

    #[test]
    fn tokenizer_covers_full_utf8_input_including_cjk_without_gaps() {
        let src = "pub fn 问候() { let s = \"你好\"; // 注释\n }";
        let tokens = tokenize_code(src, CodeLanguage::Rust);
        assert!(!tokens.is_empty());
        assert_eq!(tokens.first().unwrap().range.start, 0);
        assert_eq!(tokens.last().unwrap().range.end, src.len());
        for pair in tokens.windows(2) {
            assert_eq!(pair[0].range.end, pair[1].range.start);
        }
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Keyword));
        assert!(tokens.iter().any(|t| t.kind == TokenKind::String));
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Comment));
    }

    #[test]
    fn text_transforms_succeed_and_reject_invalid_inputs_cleanly() {
        assert_eq!(
            apply_text_transform("  hello  \n  world  \n", TextTransform::TrimWhitespace).unwrap(),
            "hello\n  world"
        );
        assert_eq!(
            apply_text_transform("a\r\nb\n\nc", TextTransform::StripNewlines).unwrap(),
            "a b c"
        );
        assert_eq!(
            apply_text_transform("a\nb\na\nc\nb", TextTransform::DedupeLines).unwrap(),
            "a\nb\nc"
        );
        assert_eq!(
            apply_text_transform("hello world", TextTransform::TitleCase).unwrap(),
            "Hello World"
        );
        assert_eq!(
            apply_text_transform("{\"a\":1}", TextTransform::JsonPretty).unwrap(),
            "{\n  \"a\": 1\n}"
        );
        assert_eq!(
            apply_text_transform("{\n  \"a\": 1\n}", TextTransform::JsonMinify).unwrap(),
            "{\"a\":1}"
        );
        assert!(matches!(
            apply_text_transform("not json", TextTransform::JsonPretty),
            Err(TransformError::InvalidJson(_))
        ));
        let encoded = apply_text_transform("hello 世界", TextTransform::UrlEncode).unwrap();
        assert_eq!(encoded, "hello%20%E4%B8%96%E7%95%8C");
        assert_eq!(
            apply_text_transform(&encoded, TextTransform::UrlDecode).unwrap(),
            "hello 世界"
        );
        assert_eq!(
            apply_text_transform("bad%ZZ", TextTransform::UrlDecode),
            Err(TransformError::InvalidUrlEncoding)
        );
        let formatted_ts =
            apply_text_transform("1700000000", TextTransform::TimestampToDate).unwrap();
        assert!(formatted_ts.contains("2023-11-1"));
        assert_eq!(
            apply_text_transform("not-a-ts", TextTransform::TimestampToDate),
            Err(TransformError::InvalidTimestamp)
        );
        let unix =
            apply_text_transform("2023-11-14T22:13:20Z", TextTransform::DateToTimestamp).unwrap();
        assert_eq!(unix, "1700000000");
        assert_eq!(
            apply_text_transform("not-a-date", TextTransform::DateToTimestamp),
            Err(TransformError::InvalidDate)
        );
    }

    #[test]
    fn search_query_parser_handles_structured_syntax_invalid_fallback_and_literal_mode() {
        let now = Local::now();
        let q = parse_search_query_at(
            "app:Code type:code date:today device:MacBook #工作 foo:bar hello",
            false,
            now,
        );
        assert!(q.has_structured_syntax);
        assert_eq!(q.app_filters, vec!["Code"]);
        assert_eq!(q.type_filters, vec![TypeFilter::Code]);
        assert_eq!(q.date_filters.len(), 1);
        assert_eq!(q.device_filters, vec!["MacBook"]);
        assert_eq!(q.tag_filters, vec!["工作"]);
        // Unrecognized prefix `foo:bar` stays a plain term
        assert_eq!(q.terms, vec!["foo:bar", "hello"]);

        // Invalid date/type syntax falls back to plain text instead of breaking search
        let invalid = parse_search_query_at("date:notadate type:invalid #2563EB", false, now);
        assert!(!invalid.has_structured_syntax);
        assert_eq!(
            invalid.terms,
            vec!["date:notadate", "type:invalid", "#2563EB"]
        );

        // Literal mode keeps every token verbatim
        let lit = parse_search_query_at("app:Code #work", true, now);
        assert!(lit.literal_mode);
        assert!(!lit.has_structured_syntax);
        assert!(lit.app_filters.is_empty());
        assert!(lit.tag_filters.is_empty());
        assert_eq!(lit.terms, vec!["app:Code", "#work"]);
    }

    #[test]
    fn pinyin_initials_heteronym_and_bounded_fuzzy_search_match_accurately() {
        // Full pinyin & initials
        assert!(matches_text_term("剪贴板历史记录", "jiantieban", false));
        assert!(matches_text_term("剪贴板历史记录", "jtb", false));
        assert!(matches_text_term("剪贴板历史记录", "jtbls", false));
        assert!(matches_text_term("剪贴板历史记录", "jiant", false));

        // Heteronym (多音字): 重庆 -> chongqing / zhongqing / cq / zq
        assert!(matches_text_term("重庆火锅", "chongqing", false));
        assert!(matches_text_term("重庆火锅", "cq", false));
        assert!(matches_text_term("重要文档", "zhongyao", false));
        assert!(matches_text_term("重要文档", "zy", false));

        // Bounded fuzzy ASCII
        assert!(matches_text_term(
            "Snipark Clipboard Manager",
            "snprk",
            false
        ));
        assert!(!matches_text_term(
            "Snipark Clipboard Manager",
            "snprk",
            true
        ));
        // Literal mode disables pinyin fallback
        assert!(!matches_text_term("剪贴板历史记录", "jtb", true));
        // Random distant letters should not spuriously fuzzy match
        assert!(!matches_text_term(
            "alpha beta gamma delta epsilon zeta",
            "abgz",
            false
        ));
    }
}
