use url::Url;

use crate::model::{ContentKind, Representation, RepresentationPayload};

/// Classifies clipboard representations strictly per doc/02-interaction.md:
/// 1. Files first -> File
/// 2. Images second -> Image
/// 3. Complete standalone URL -> Link
/// 4. High-confidence code -> Code
/// 5. Everything else -> Text
pub fn classify_representations(representations: &[Representation]) -> ContentKind {
    if representations.iter().any(
        |r| matches!(r.payload, RepresentationPayload::FileList { ref files } if !files.is_empty()),
    ) {
        return ContentKind::File;
    }

    if representations.iter().any(|r| {
        matches!(
            r.payload,
            RepresentationPayload::ImageBytes { .. } | RepresentationPayload::ImageRef(_)
        )
    }) {
        return ContentKind::Image;
    }

    let plain = representations.iter().find_map(|r| match &r.payload {
        RepresentationPayload::PlainText { text } => Some(text.as_str()),
        _ => None,
    });

    if let Some(text) = plain {
        let trimmed = text.trim();
        if is_complete_url(trimmed) {
            return ContentKind::Link;
        }
        if is_high_confidence_code(trimmed) {
            return ContentKind::Code;
        }
    }

    ContentKind::Text
}

fn is_complete_url(trimmed: &str) -> bool {
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    match parsed.scheme() {
        "http" | "https" | "ftp" => parsed.host_str().is_some_and(|h| !h.is_empty()),
        "file" => !parsed.path().is_empty(),
        _ => false,
    }
}

fn is_high_confidence_code(trimmed: &str) -> bool {
    if trimmed.len() < 8 {
        return false;
    }

    // Fenced code blocks or shebang
    if trimmed.starts_with("```") || trimmed.starts_with("#!/") {
        return true;
    }

    // Valid structured JSON object or array (not a plain number/string)
    if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']')))
        && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
    {
        return true;
    }

    let lines: Vec<&str> = trimmed.lines().collect();
    let mut score: u32 = 0;

    // Strong language-opening tokens
    let strong_prefixes = [
        "fn ",
        "pub fn ",
        "async fn ",
        "struct ",
        "pub struct ",
        "impl ",
        "use ",
        "import ",
        "export ",
        "const ",
        "let ",
        "var ",
        "function ",
        "class ",
        "def ",
        "async def ",
        "package ",
        "SELECT ",
        "INSERT ",
        "UPDATE ",
        "DELETE ",
        "CREATE TABLE ",
        "<!DOCTYPE ",
        "<html",
        "<svg",
        "#include ",
    ];

    for line in &lines {
        let l = line.trim_start();
        if strong_prefixes.iter().any(|p| l.starts_with(p)) {
            score += 2;
        }
    }

    // Structural syntax markers
    let has_braces = trimmed.contains('{') && trimmed.contains('}');
    let has_parens = trimmed.contains('(') && trimmed.contains(')');
    let has_arrow = trimmed.contains("->") || trimmed.contains("=>");
    let has_double_colon = trimmed.contains("::");
    let semicolon_lines = lines.iter().filter(|l| l.trim_end().ends_with(';')).count();
    let indented_lines = lines
        .iter()
        .filter(|l| l.starts_with("  ") || l.starts_with('\t'))
        .count();

    if has_braces && has_parens {
        score += 2;
    }
    if has_arrow {
        score += 1;
    }
    if has_double_colon {
        score += 1;
    }
    if semicolon_lines >= 2 || (lines.len() == 1 && semicolon_lines == 1 && has_parens) {
        score += 2;
    }
    if lines.len() >= 3 && indented_lines >= 2 && (has_braces || trimmed.contains(':')) {
        score += 2;
    }

    score >= 3
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::FileRef;

    #[test]
    fn files_and_images_take_priority_over_text() {
        let reps = vec![
            Representation::plain_text("https://example.com"),
            Representation::file_list(vec![FileRef {
                path: "/tmp/a.txt".into(),
                name: "a.txt".into(),
            }]),
        ];
        assert_eq!(classify_representations(&reps), ContentKind::File);

        let img_reps = vec![
            Representation::plain_text("fn main() {}"),
            Representation::image_bytes(vec![1, 2, 3], 10, 10, "image/png"),
        ];
        assert_eq!(classify_representations(&img_reps), ContentKind::Image);
    }

    #[test]
    fn url_requires_complete_single_token() {
        assert_eq!(
            classify_representations(&[Representation::plain_text("https://snipark.dev/docs")]),
            ContentKind::Link
        );
        assert_eq!(
            classify_representations(&[Representation::plain_text(
                "check https://snipark.dev for details"
            )]),
            ContentKind::Text
        );
    }

    #[test]
    fn code_detection_avoids_ordinary_prose() {
        let rust_code = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}";
        assert_eq!(
            classify_representations(&[Representation::plain_text(rust_code)]),
            ContentKind::Code
        );

        let json_blob = r#"{"name": "Snipark", "version": 1}"#;
        assert_eq!(
            classify_representations(&[Representation::plain_text(json_blob)]),
            ContentKind::Code
        );

        let prose = "今天下午三点开会，记得带上项目计划和预算说明。";
        assert_eq!(
            classify_representations(&[Representation::plain_text(prose)]),
            ContentKind::Text
        );
    }
}
