use snipark_domain::Rect;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum OcrError {
    #[error("local OCR engine is unavailable on this platform")]
    Unavailable,
    #[error("permission denied for OCR engine")]
    PermissionDenied,
    #[error("image exceeds OCR dimension limits: {0}")]
    ImageTooLarge(String),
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

    /// Extracts recognized text whose bounding box intersects `sel_rect` (image pixel coords).
    pub fn select_text_in_rect(&self, sel_rect: Rect) -> String {
        let mut out_lines = Vec::new();
        for line in &self.lines {
            if !rects_intersect(sel_rect, line.bounds) {
                continue;
            }
            if line.words.is_empty() {
                out_lines.push(line.text.trim().to_string());
            } else {
                let picked: Vec<&str> = line
                    .words
                    .iter()
                    .filter(|w| rects_intersect(sel_rect, w.bounds))
                    .map(|w| w.text.as_str())
                    .collect();
                if !picked.is_empty() {
                    out_lines.push(picked.join(" "));
                }
            }
        }
        out_lines.join("\n")
    }
}

fn rects_intersect(a: Rect, b: Rect) -> bool {
    a.left() < b.right() && a.right() > b.left() && a.top() < b.bottom() && a.bottom() > b.top()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_order_and_rect_selection_work() {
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
        assert_eq!(
            res.select_text_in_rect(Rect::new(0.0, 0.0, 80.0, 40.0)),
            "Hello"
        );
    }
}
