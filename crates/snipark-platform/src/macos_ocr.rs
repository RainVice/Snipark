use objc2::msg_send;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString};
use snipark_capture::{OcrEnginePort, OcrError, OcrLine, OcrResult, OcrWord, PixelBuffer};
use snipark_domain::Rect;

#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}

/// Zero-binary-bloat macOS native offline OCR powered by `Apple Vision` (`VNRecognizeTextRequest`, Decision D08).
pub struct MacosVisionOcr;

impl OcrEnginePort for MacosVisionOcr {
    fn engine_id(&self) -> &'static str {
        "apple-vision"
    }

    fn recognize(&self, image: &PixelBuffer) -> Result<OcrResult, OcrError> {
        if image.width == 0 || image.height == 0 {
            return Err(OcrError::EngineFailed("empty image".into()));
        }
        let png = image
            .to_png()
            .map_err(|e| OcrError::EngineFailed(e.to_string()))?;

        let Some(req_cls) = AnyClass::get(c"VNRecognizeTextRequest") else {
            return Err(OcrError::Unavailable);
        };
        let Some(handler_cls) = AnyClass::get(c"VNImageRequestHandler") else {
            return Err(OcrError::Unavailable);
        };

        let ns_data = NSData::with_bytes(&png);
        let empty_opts: objc2::rc::Retained<NSDictionary<NSString, NSString>> = NSDictionary::new();

        // SAFETY: Invokes standard Apple Vision synchronous text recognition request on PNG bytes.
        unsafe {
            let req_alloc: *mut AnyObject = msg_send![req_cls, alloc];
            let req: *mut AnyObject = msg_send![req_alloc, init];
            if req.is_null() {
                return Err(OcrError::EngineFailed(
                    "VNRecognizeTextRequest init failed".into(),
                ));
            }
            // VNRequestTextRecognitionLevelAccurate = 0
            let _: () = msg_send![req, setRecognitionLevel: 0isize];
            let _: () = msg_send![req, setUsesLanguageCorrection: Bool::YES];
            let l_zh_hans = NSString::from_str("zh-Hans");
            let l_zh_hant = NSString::from_str("zh-Hant");
            let l_en = NSString::from_str("en-US");
            let langs = NSArray::from_slice(&[&*l_zh_hans, &*l_zh_hant, &*l_en]);
            let _: () = msg_send![req, setRecognitionLanguages: &*langs];

            let h_alloc: *mut AnyObject = msg_send![handler_cls, alloc];
            let handler: *mut AnyObject = msg_send![
                h_alloc,
                initWithData: &*ns_data,
                options: &*empty_opts
            ];
            if handler.is_null() {
                let _: () = msg_send![req, release];
                return Err(OcrError::EngineFailed(
                    "VNImageRequestHandler init failed".into(),
                ));
            }

            let req_array: *mut AnyObject = msg_send![
                AnyClass::get(c"NSArray").unwrap_or(req_cls),
                arrayWithObject: req
            ];
            let mut err_ptr: *mut AnyObject = std::ptr::null_mut();
            let ok_raw: Bool = msg_send![
                handler,
                performRequests: req_array,
                error: &mut err_ptr as *mut *mut AnyObject
            ];
            let ok = ok_raw.as_bool();

            let mut out_lines = Vec::new();
            if ok {
                let results: *mut AnyObject = msg_send![req, results];
                if !results.is_null() {
                    let count: usize = msg_send![results, count];
                    let img_w = image.width as f32;
                    let img_h = image.height as f32;
                    for i in 0..count {
                        let obs: *mut AnyObject = msg_send![results, objectAtIndex: i];
                        if obs.is_null() {
                            continue;
                        }
                        let candidates: *mut AnyObject = msg_send![obs, topCandidates: 1usize];
                        if candidates.is_null() {
                            continue;
                        }
                        let cand_count: usize = msg_send![candidates, count];
                        if cand_count == 0 {
                            continue;
                        }
                        let best: *mut AnyObject = msg_send![candidates, objectAtIndex: 0usize];
                        let ns_str: *mut NSString = msg_send![best, string];
                        if ns_str.is_null() {
                            continue;
                        }
                        let text = (*ns_str).to_string();
                        // Vision boundingBox uses normalized bottom-left coordinates (0..1).
                        let bb: objc2_foundation::NSRect = msg_send![obs, boundingBox];
                        let rx = (bb.origin.x as f32) * img_w;
                        let ry = (1.0 - (bb.origin.y as f32 + bb.size.height as f32)) * img_h;
                        let rw = (bb.size.width as f32) * img_w;
                        let rh = (bb.size.height as f32) * img_h;
                        let bounds = Rect::new(rx, ry, rw, rh);
                        out_lines.push(OcrLine {
                            text: text.clone(),
                            bounds,
                            words: vec![OcrWord { text, bounds }],
                        });
                    }
                }
            }

            let _: () = msg_send![handler, release];
            let _: () = msg_send![req, release];

            if !ok {
                return Err(OcrError::EngineFailed(
                    "Vision performRequests failed".into(),
                ));
            }
            Ok(OcrResult::from_lines(self.engine_id(), out_lines))
        }
    }
}
