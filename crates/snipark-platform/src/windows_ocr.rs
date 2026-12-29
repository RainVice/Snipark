use snipark_capture::{OcrEnginePort, OcrError, OcrLine, OcrResult, OcrWord, PixelBuffer};
use snipark_domain::Rect;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

/// Zero-binary-bloat Windows native offline OCR powered by `Windows.Media.Ocr` (Decision D08).
pub struct WindowsNativeOcr;

impl OcrEnginePort for WindowsNativeOcr {
    fn engine_id(&self) -> &'static str {
        "windows-media-ocr"
    }

    fn recognize(&self, image: &PixelBuffer) -> Result<OcrResult, OcrError> {
        if image.width == 0 || image.height == 0 {
            return Err(OcrError::EngineFailed("empty image".into()));
        }

        // SAFETY: Initializes WinRT apartment for the current worker thread and balances it on drop.
        let ro_init = unsafe { RoInitialize(RO_INIT_MULTITHREADED).is_ok() };
        struct RoGuard(bool);
        impl Drop for RoGuard {
            fn drop(&mut self) {
                if self.0 {
                    // SAFETY: Matches successful `RoInitialize` above on the same thread.
                    unsafe { RoUninitialize() };
                }
            }
        }
        let _guard = RoGuard(ro_init);

        let max_dim = OcrEngine::MaxImageDimension().unwrap_or(4096);
        let scaled = if image.width.max(image.height) > max_dim {
            image.downscale_fit(max_dim)
        } else {
            image.clone()
        };
        let sx = image.width as f32 / scaled.width.max(1) as f32;
        let sy = image.height as f32 / scaled.height.max(1) as f32;

        let engine =
            OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| OcrError::Unavailable)?;

        let bgra = scaled.to_bgra8();
        let writer = DataWriter::new().map_err(|e| OcrError::EngineFailed(e.to_string()))?;
        writer
            .WriteBytes(&bgra)
            .map_err(|e| OcrError::EngineFailed(e.to_string()))?;
        let buffer = writer
            .DetachBuffer()
            .map_err(|e| OcrError::EngineFailed(e.to_string()))?;

        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            scaled.width as i32,
            scaled.height as i32,
        )
        .map_err(|e| OcrError::EngineFailed(e.to_string()))?;

        let op = engine
            .RecognizeAsync(&bitmap)
            .map_err(|e| OcrError::EngineFailed(e.to_string()))?;
        let win_result = op
            .join()
            .map_err(|e| OcrError::EngineFailed(e.to_string()))?;
        let lines_view = win_result
            .Lines()
            .map_err(|e| OcrError::EngineFailed(e.to_string()))?;
        let line_count = lines_view
            .Size()
            .map_err(|e| OcrError::EngineFailed(e.to_string()))?;

        let mut out_lines = Vec::with_capacity(line_count as usize);
        for li in 0..line_count {
            let Ok(line) = lines_view.GetAt(li) else {
                continue;
            };
            let text = line.Text().map(|s| s.to_string_lossy()).unwrap_or_default();
            let mut words_out = Vec::new();
            let (mut min_x, mut min_y, mut max_x, mut max_y) = (f32::MAX, f32::MAX, 0.0f32, 0.0f32);
            if let Ok(words_view) = line.Words()
                && let Ok(wc) = words_view.Size()
            {
                for wi in 0..wc {
                    let Ok(word) = words_view.GetAt(wi) else {
                        continue;
                    };
                    let w_text = word.Text().map(|s| s.to_string_lossy()).unwrap_or_default();
                    let Ok(br) = word.BoundingRect() else {
                        continue;
                    };
                    let rect = Rect::new(br.X * sx, br.Y * sy, br.Width * sx, br.Height * sy);
                    min_x = min_x.min(rect.left());
                    min_y = min_y.min(rect.top());
                    max_x = max_x.max(rect.right());
                    max_y = max_y.max(rect.bottom());
                    words_out.push(OcrWord {
                        text: w_text,
                        bounds: rect,
                    });
                }
            }
            let bounds = if min_x < max_x && min_y < max_y {
                Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
            } else {
                Rect::new(0.0, li as f32 * 20.0, 10.0, 16.0)
            };
            out_lines.push(OcrLine {
                text,
                bounds,
                words: words_out,
            });
        }

        Ok(OcrResult::from_lines(self.engine_id(), out_lines))
    }
}
