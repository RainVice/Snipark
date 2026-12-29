use snipark_domain::Rect;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum OcrError {
    #[error("local OCR engine is unavailable on this platform")]
    Unavailable,
    #[error("permission denied for OCR engine")]
    PermissionDenied,
    #[error("OCR recognition failed: {0}")]
    EngineFailed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrWord {
    pub text: String,
    /// Bounding box in original image pixel coordinates.
    pub bounds: Rect,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrLine {
    pub text: String,
    /// Bounding box in original image pixel coordinates.
    pub bounds: Rect,
    pub words: Vec<OcrWord>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrResult {
    pub engine_id: String,
    pub lines: Vec<OcrLine>,
    pub full_text: String,
}

impl OcrResult {
    /// Sorts lines into natural top-to-bottom, left-to-right reading order (`G06`).
    pub fn from_lines(engine_id: impl Into<String>, mut lines: Vec<OcrLine>) -> Self {
        lines.sort_by(|a, b| {
            let line_h = a.bounds.size.height.max(b.bounds.size.height).max(12.0);
            let same_row = (a.bounds.top() - b.bounds.top()).abs() <= line_h * 0.45;
            if same_row {
                a.bounds.left().total_cmp(&b.bounds.left())
            } else {
                a.bounds.top().total_cmp(&b.bounds.top())
            }
        });
        let full_text = lines
            .iter()
            .map(|l| l.text.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        Self {
            engine_id: engine_id.into(),
            lines,
            full_text,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.full_text.trim().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_order_sorts_lines_top_to_bottom_left_to_right() {
        let lines = vec![
            OcrLine {
                text: "World".into(),
                bounds: Rect::new(120.0, 14.0, 60.0, 20.0),
                words: vec![OcrWord {
                    text: "World".into(),
                    bounds: Rect::new(120.0, 14.0, 60.0, 20.0),
                }],
            },
            OcrLine {
                text: "Second line".into(),
                bounds: Rect::new(10.0, 60.0, 100.0, 20.0),
                words: vec![],
            },
            OcrLine {
                text: "Hello".into(),
                bounds: Rect::new(10.0, 10.0, 60.0, 20.0),
                words: vec![OcrWord {
                    text: "Hello".into(),
                    bounds: Rect::new(10.0, 10.0, 60.0, 20.0),
                }],
            },
        ];

        let res = OcrResult::from_lines("test-ocr", lines);
        assert_eq!(res.full_text, "Hello\nWorld\nSecond line");
        assert!(!res.is_empty());
    }
}
