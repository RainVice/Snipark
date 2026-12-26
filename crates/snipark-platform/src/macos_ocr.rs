use objc2::rc::autoreleasepool;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{msg_send, sel};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSRect, NSString};

use snipark_capture::{OcrEnginePort, OcrError, OcrLine, OcrResult, PixelBuffer};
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
            .encode_png()
            .map_err(|e| OcrError::EngineFailed(e.to_string()))?;

        // Drain all autoreleased Vision/Foundation objects on this background worker thread.
        autoreleasepool(|_| {
            let Some(req_handler_cls) = AnyClass::get(c"VNImageRequestHandler") else {
                return Err(OcrError::Unavailable);
            };
            let Some(text_req_cls) = AnyClass::get(c"VNRecognizeTextRequest") else {
                return Err(OcrError::Unavailable);
            };

            let data = NSData::with_bytes(&png);
            let empty_opts = NSDictionary::<NSString, AnyObject>::new();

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

                let ns_arr_cls = AnyClass::get(c"NSArray");
                let Some(ns_arr_cls) = ns_arr_cls else {
                    let _: () = msg_send![handler, release];
                    let _: () = msg_send![req, release];
                    return Err(OcrError::Unavailable);
                };
                let requests: *mut AnyObject = msg_send![ns_arr_cls, arrayWithObject: req];
                let mut err_ptr: *mut AnyObject = std::ptr::null_mut();
                let ok: Bool = msg_send![
                    handler,
                    performRequests: requests,
                    error: &mut err_ptr
                ];

                let mut lines = Vec::new();
                if ok == Bool::YES {
                    let results: *mut AnyObject = msg_send![req, results];
                    if !results.is_null() {
                        let arr = &*(results.cast::<NSArray<AnyObject>>());
                        let w = image.width as f32;
                        let h = image.height as f32;
                        for obs in arr.iter() {
                            let candidates: *mut AnyObject =
                                msg_send![&*obs, topCandidates: 1usize];
                            if candidates.is_null() {
                                continue;
                            }
                            let c_arr = &*(candidates.cast::<NSArray<AnyObject>>());
                            let Some(top) = c_arr.firstObject() else {
                                continue;
                            };
                            let text_ptr: *mut AnyObject = msg_send![&*top, string];
                            if text_ptr.is_null() {
                                continue;
                            }
                            let text = (&*(text_ptr.cast::<NSString>())).to_string();
                            if text.trim().is_empty() {
                                continue;
                            }
                            let bbox: NSRect = msg_send![&*obs, boundingBox];
                            // Vision normalized coordinates use bottom-left origin in [0, 1].
                            let x = (bbox.origin.x as f32 * w).clamp(0.0, w);
                            let bw = (bbox.size.width as f32 * w).clamp(1.0, w);
                            let bh = (bbox.size.height as f32 * h).clamp(1.0, h);
                            let y = ((1.0 - (bbox.origin.y + bbox.size.height)) as f32 * h)
                                .clamp(0.0, h);
                            lines.push(OcrLine {
                                text,
                                bounds: Rect::new(x, y, bw, bh),
                                words: Vec::new(),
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
