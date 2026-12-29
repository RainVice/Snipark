use std::path::{Path, PathBuf};

use snipark_domain::OcrEngineChoice;

/// A single downloadable file belonging to an optional offline PP-OCRv6 model pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OcrModelFileSpec {
    pub url: &'static str,
    pub rel_path: &'static str,
    pub size_bytes: u64,
    pub sha256: &'static str,
}

/// Official PaddlePaddle PP-OCRv6 ONNX model pack metadata (Apache-2.0, Hugging Face).
/// Packs are never bundled into the installer and are downloaded strictly on explicit user action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OcrModelPack {
    pub choice: OcrEngineChoice,
    pub id: &'static str,
    pub total_bytes: u64,
    pub files: &'static [OcrModelFileSpec],
}

impl OcrModelPack {
    pub fn pack_dir(&self, models_root: &Path) -> PathBuf {
        models_root.join("ppocrv6").join(self.id)
    }

    pub fn det_dir(&self, models_root: &Path) -> PathBuf {
        self.pack_dir(models_root).join("det")
    }

    pub fn rec_dir(&self, models_root: &Path) -> PathBuf {
        self.pack_dir(models_root).join("rec")
    }
}

const TINY_FILES: &[OcrModelFileSpec] = &[
    OcrModelFileSpec {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_tiny_det_onnx/resolve/main/inference.onnx",
        rel_path: "det/inference.onnx",
        size_bytes: 1_780_590,
        sha256: "193bab7a04fca699a6c82e6abb5b81bdb28177f0abd4062552b04908dafb19f8",
    },
    OcrModelFileSpec {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_tiny_det_onnx/resolve/main/inference.yml",
        rel_path: "det/inference.yml",
        size_bytes: 883,
        sha256: "3ac018be6f97499a08faa3bbdeb33640968d9307f6736d152902747a9f259593",
    },
    OcrModelFileSpec {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_tiny_rec_onnx/resolve/main/inference.onnx",
        rel_path: "rec/inference.onnx",
        size_bytes: 4_462_639,
        sha256: "9ef676d6ed3c88256a2d92c640c44f25b0c40947e111b14b8be8f594091563e6",
    },
    OcrModelFileSpec {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_tiny_rec_onnx/resolve/main/inference.yml",
        rel_path: "rec/inference.yml",
        size_bytes: 55_571,
        sha256: "66170210bad538e83fff3c4a3867e547d6bf20b50d64b20347c4b913f3034ea1",
    },
];

const SMALL_FILES: &[OcrModelFileSpec] = &[
    OcrModelFileSpec {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_det_onnx/resolve/main/inference.onnx",
        rel_path: "det/inference.onnx",
        size_bytes: 9_880_512,
        sha256: "d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e",
    },
    OcrModelFileSpec {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_det_onnx/resolve/main/inference.yml",
        rel_path: "det/inference.yml",
        size_bytes: 885,
        sha256: "193f435274bf9f0b5f71a929bbfbcf148282df7e633b34e7c373e8f44741b516",
    },
    OcrModelFileSpec {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/resolve/main/inference.onnx",
        rel_path: "rec/inference.onnx",
        size_bytes: 21_159_378,
        sha256: "5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634",
    },
    OcrModelFileSpec {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/resolve/main/inference.yml",
        rel_path: "rec/inference.yml",
        size_bytes: 150_579,
        sha256: "ab078671bb49f06228eadccd34f1bb501e157f7a047095ffb943ba81512c77d1",
    },
];

const MEDIUM_FILES: &[OcrModelFileSpec] = &[
    OcrModelFileSpec {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_det_onnx/resolve/main/inference.onnx",
        rel_path: "det/inference.onnx",
        size_bytes: 62_032_837,
        sha256: "eb13b44b25bb36f89528b68720af8a61d9cf381176107f465db1757b65d086e1",
    },
    OcrModelFileSpec {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_det_onnx/resolve/main/inference.yml",
        rel_path: "det/inference.yml",
        size_bytes: 886,
        sha256: "7298d5ead546584af2504d03355f881ac7a7bc0eb1e282d3e159277c1d0af871",
    },
    OcrModelFileSpec {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_rec_onnx/resolve/main/inference.onnx",
        rel_path: "rec/inference.onnx",
        size_bytes: 76_554_979,
        sha256: "9c09abf0957f7968c7586464b7397b84ad2387a0497a351af40e9acc71b673ba",
    },
    OcrModelFileSpec {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_rec_onnx/resolve/main/inference.yml",
        rel_path: "rec/inference.yml",
        size_bytes: 150_580,
        sha256: "991b700facf5b50a7de193468207d5f4255b538dde0d312ae3b7c7a9b6873129",
    },
];

pub const OCR_MODEL_PACKS: &[OcrModelPack] = &[
    OcrModelPack {
        choice: OcrEngineChoice::PpOcrV6Tiny,
        id: "ppocrv6-tiny",
        total_bytes: 6_299_683,
        files: TINY_FILES,
    },
    OcrModelPack {
        choice: OcrEngineChoice::PpOcrV6Small,
        id: "ppocrv6-small",
        total_bytes: 31_191_354,
        files: SMALL_FILES,
    },
    OcrModelPack {
        choice: OcrEngineChoice::PpOcrV6Medium,
        id: "ppocrv6-medium",
        total_bytes: 138_739_282,
        files: MEDIUM_FILES,
    },
];

pub fn pack_for_engine(choice: OcrEngineChoice) -> Option<&'static OcrModelPack> {
    OCR_MODEL_PACKS.iter().find(|p| p.choice == choice)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrModelInstallState {
    NotInstalled,
    Downloading {
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    Installed {
        bytes: u64,
    },
    Failed(String),
}

pub fn format_bytes_human(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_pack_totals_and_hashes_are_valid() {
        for pack in OCR_MODEL_PACKS {
            let sum: u64 = pack.files.iter().map(|f| f.size_bytes).sum();
            assert_eq!(pack.total_bytes, sum, "mismatch for {}", pack.id);
            for file in pack.files {
                assert!(file.url.starts_with("https://huggingface.co/PaddlePaddle/"));
                assert_eq!(file.sha256.len(), 64, "bad sha256 len for {}", file.url);
                assert!(
                    file.sha256
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                );
            }
        }
        assert!(pack_for_engine(OcrEngineChoice::System).is_none());
        assert!(pack_for_engine(OcrEngineChoice::PpOcrV6Small).is_some());
    }

    #[test]
    fn format_bytes_human_scales_cleanly() {
        assert_eq!(format_bytes_human(512), "512 B");
        assert_eq!(format_bytes_human(2048), "2 KB");
        assert_eq!(format_bytes_human(31_191_354), "29.7 MB");
    }
}
