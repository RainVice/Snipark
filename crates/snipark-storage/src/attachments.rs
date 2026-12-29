use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use uuid::Uuid;

use snipark_domain::ImageAttachment;

use crate::error::StorageError;

#[derive(Debug, Clone)]
pub struct AttachmentStore {
    root: PathBuf,
}

impl AttachmentStore {
    pub fn new(root: PathBuf) -> Result<Self, StorageError> {
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Atomically publishes image bytes to the controlled attachments directory using
    /// write-to-temp -> flush -> rename so partial files never become visible.
    pub fn publish_image(
        &self,
        bytes: &[u8],
        width: u32,
        height: u32,
        mime: &str,
    ) -> Result<ImageAttachment, StorageError> {
        let sha256 = hex::encode(Sha256::digest(bytes));
        let ext = match mime {
            "image/jpeg" | "image/jpg" => "jpg",
            "image/webp" => "webp",
            "image/gif" => "gif",
            "image/bmp" => "bmp",
            _ => "png",
        };

        let rel_path = format!("{sha256}.{ext}");
        let final_path = self.root.join(&rel_path);

        if !final_path.exists() {
            let tmp_name = format!(".tmp-{}-{}.part", sha256, Uuid::new_v4());
            let tmp_path = self.root.join(tmp_name);
            let write_result = (|| -> Result<(), StorageError> {
                let mut file = fs::File::create(&tmp_path)?;
                file.write_all(bytes)?;
                file.sync_all()?;
                Ok(())
            })();

            if let Err(err) = write_result {
                let _ = fs::remove_file(&tmp_path);
                return Err(err);
            }

            if let Err(err) = fs::rename(&tmp_path, &final_path) {
                let _ = fs::remove_file(&tmp_path);
                if !final_path.exists() {
                    return Err(StorageError::Io(err));
                }
            }
        }

        let (resolved_w, resolved_h) = if width > 0 && height > 0 {
            (width, height)
        } else {
            image::ImageReader::new(std::io::Cursor::new(bytes))
                .with_guessed_format()
                .ok()
                .and_then(|reader| reader.into_dimensions().ok())
                .unwrap_or((width, height))
        };

        Ok(ImageAttachment {
            attachment_id: format!("att_{sha256}"),
            rel_path,
            sha256,
            byte_size: bytes.len() as u64,
            width: resolved_w,
            height: resolved_h,
            mime: mime.to_string(),
        })
    }

    pub fn resolve_path(&self, rel_path: &str) -> Result<PathBuf, StorageError> {
        // Prevent path traversal outside the controlled directory.
        if rel_path.contains("..") || rel_path.contains('/') || rel_path.contains('\\') {
            return Err(StorageError::CorruptDatabase(format!(
                "invalid attachment relative path: {rel_path}"
            )));
        }
        Ok(self.root.join(rel_path))
    }

    pub fn read_bytes(&self, rel_path: &str) -> Result<Vec<u8>, StorageError> {
        let full = self.resolve_path(rel_path)?;
        Ok(fs::read(full)?)
    }

    pub fn remove_file(&self, rel_path: &str) -> Result<(), StorageError> {
        let full = self.resolve_path(rel_path)?;
        if full.exists() {
            fs::remove_file(full)?;
        }
        Ok(())
    }

    /// Removes temporary files and unreferenced files strictly inside the controlled directory.
    pub fn clean_orphans(
        &self,
        referenced_rel_paths: &HashSet<String>,
    ) -> Result<u64, StorageError> {
        let mut removed_bytes = 0u64;
        if !self.root.exists() {
            return Ok(0);
        }
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if file_name.starts_with(".tmp-") || !referenced_rel_paths.contains(file_name) {
                let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
                if fs::remove_file(&path).is_ok() {
                    removed_bytes += len;
                }
            }
        }
        Ok(removed_bytes)
    }

    pub fn total_bytes(&self) -> Result<u64, StorageError> {
        let mut total = 0u64;
        if !self.root.exists() {
            return Ok(0);
        }
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if let Ok(meta) = entry.metadata()
                && meta.is_file()
            {
                total += meta.len();
            }
        }
        Ok(total)
    }
}
