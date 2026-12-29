use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{msg_send, sel};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSRect, NSString};

use snipark_capture::{OcrEnginePort, OcrError, OcrLine, OcrResult, OcrWord, PixelBuffer};
use snipark_domain::Rect;

// SAFETY: Links Apple's standard Vision framework so runtime ObjC class lookups resolve cleanly.
#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}

/// Zero-binary-bloat macOS native offline OCR powered by Apple Vision (`VNRecognizeTextRequest`, D08).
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

        // Drain all autoreleased Vision/Foundation objects on this background worker thread.
        autoreleasepool(|_| {
            let Some(req_handler_cls) = AnyClass::get(c"VNImageRequestHandler") else {
                return Err(OcrError::Unavailable);
            };
            let Some(text_req_cls) = AnyClass::get(c"VNRecognizeTextRequest") else {
                return Err(OcrError::Unavailable);
            };
            let Some(ns_arr_cls) = AnyClass::get(c"NSArray") else {
                return Err(OcrError::Unavailable);
            };

            let data = NSData::with_bytes(&png);
            let empty_opts: Retained<NSDictionary<NSString, NSString>> = NSDictionary::new();

            // SAFETY: Allocates, initializes, executes, and explicitly releases Objective-C
            // `VNRecognizeTextRequest` and `VNImageRequestHandler` instances inside an active
            // `autoreleasepool` on the current worker thread.
            unsafe {
                let req_alloc: *mut AnyObject = msg_send![text_req_cls, alloc];
                let req: *mut AnyObject = msg_send![req_alloc, init];
                if req.is_null() {
                    return Err(OcrError::EngineFailed(
                        "VNRecognizeTextRequest init failed".into(),
                    ));
                }

                // Request accurate recognition (0 = Accurate) with language correction enabled.
                let _: () = msg_send![req, setRecognitionLevel: 0isize];
                let _: () = msg_send![req, setUsesLanguageCorrection: Bool::YES];

                // Configure explicit CJK + English fallback languages and enable automatic
                // language detection on macOS 13+ when supported.
                let l_zh_hans = NSString::from_str("zh-Hans");
                let l_zh_hant = NSString::from_str("zh-Hant");
                let l_en = NSString::from_str("en-US");
                let langs = NSArray::from_slice(&[&*l_zh_hans, &*l_zh_hant, &*l_en]);
                let _: () = msg_send![req, setRecognitionLanguages: &*langs];

                let responds_auto: Bool = msg_send![
                    req,
                    respondsToSelector: sel!(setAutomaticallyDetectsLanguage:)
                ];
                if responds_auto == Bool::YES {
                    let _: () = msg_send![req, setAutomaticallyDetectsLanguage: Bool::YES];
                }

                let handler_alloc: *mut AnyObject = msg_send![req_handler_cls, alloc];
                let handler: *mut AnyObject = msg_send![
                    handler_alloc,
                    initWithData: &*data,
                    options: &*empty_opts
                ];
                if handler.is_null() {
                    let _: () = msg_send![req, release];
                    return Err(OcrError::EngineFailed(
                        "VNImageRequestHandler init failed".into(),
                    ));
                }

                let requests: *mut AnyObject = msg_send![ns_arr_cls, arrayWithObject: req];
                let mut err_ptr: *mut AnyObject = std::ptr::null_mut();
                let ok: Bool = msg_send![
                    handler,
                    performRequests: requests,
                    error: &mut err_ptr as *mut *mut AnyObject
                ];

                let mut lines = Vec::new();
                if ok == Bool::YES {
                    let results: *mut AnyObject = msg_send![req, results];
                    if !results.is_null() {
                        let count: usize = msg_send![results, count];
                        let w = image.width as f32;
                        let h = image.height as f32;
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
                            let top: *mut AnyObject = msg_send![candidates, objectAtIndex: 0usize];
                            if top.is_null() {
                                continue;
                            }
                            let text_ptr: *mut NSString = msg_send![top, string];
                            if text_ptr.is_null() {
                                continue;
                            }
                            let text = (*text_ptr).to_string();
                            if text.trim().is_empty() {
                                continue;
                            }
                            let bbox: NSRect = msg_send![obs, boundingBox];
                            // Vision normalized coordinates use bottom-left origin in [0, 1].
                            let x = (bbox.origin.x as f32 * w).clamp(0.0, w);
                            let bw = (bbox.size.width as f32 * w).clamp(1.0, w);
                            let bh = (bbox.size.height as f32 * h).clamp(1.0, h);
                            let y = ((1.0 - (bbox.origin.y + bbox.size.height)) as f32 * h)
                                .clamp(0.0, h);
                            let bounds = Rect::new(x, y, bw, bh);
                            lines.push(OcrLine {
                                text: text.clone(),
                                bounds,
                                words: vec![OcrWord { text, bounds }],
                            });
                        }
                    }
                }

                let _: () = msg_send![handler, release];
                let _: () = msg_send![req, release];

                if ok != Bool::YES {
                    return Err(OcrError::EngineFailed(
                        "Vision performRequests failed".into(),
                    ));
                }

                Ok(OcrResult::from_lines(self.engine_id(), lines))
            }
        })
    }
}
