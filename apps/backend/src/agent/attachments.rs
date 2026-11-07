//! Images attached to a user message.
//!
//! Each image is saved once as `.connor-state/attachments/<thread>/<sha256>.<ext>` in the
//! main repo tree (git-ignored). The thread log keeps only an [`ImageRef`] (media type,
//! path, SHA-256, name, size); the bytes are loaded into the request before a model call.
//! Limits: PNG, JPEG, GIF or WebP (checked from the bytes, not the name), at most 5 MB
//! each and 8 per message.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use sha2::{Digest, Sha256};

use super::thread::AgentThread;
use super::worktree::WorktreeHelpers;
use crate::llm::{ContentBlock, ImageRef, Message, Role};

/// Repo-relative folder of the attachment files.
pub const ATTACHMENTS_DIR: &str = ".connor-state/attachments";
/// Largest image accepted, in bytes.
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
/// Most images in one user message.
pub const MAX_IMAGES_PER_MESSAGE: usize = 8;
/// File extensions treated as images by `@path` mentions.
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];

#[derive(Debug, thiserror::Error)]
pub enum AttachmentError {
    #[error("{name}: not a PNG, JPEG, GIF or WebP image ({detail})")]
    Unsupported { name: String, detail: String },
    #[error("{name}: the image has {bytes} bytes; the limit is 5 MB")]
    TooLarge { name: String, bytes: usize },
    #[error("{count} images in one message; the limit is {MAX_IMAGES_PER_MESSAGE}")]
    TooMany { count: usize },
    #[error("{name}: invalid base64 data: {reason}")]
    Base64 { name: String, reason: String },
    #[error("cannot write {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

/// An image to attach, before it is checked and saved.
pub struct NewImage<'a> {
    /// The name the user gave; shown in transcripts.
    pub name: Option<&'a str>,
    pub bytes: &'a [u8],
}

/// The attachment folder of one repo.
pub struct AttachmentStore {
    /// The main repo root (a thread worktree root maps to it).
    root: PathBuf,
}

impl AttachmentStore {
    /// `root` may be the repo root or a thread worktree root.
    pub fn new(root: &Path) -> Self {
        Self {
            root: WorktreeHelpers::main_root(root),
        }
    }

    /// Checks and saves `images`, then adds them to the thread's unsent user turn. Nothing
    /// is added when one image fails a check.
    pub fn attach(
        &self,
        thread: &mut AgentThread,
        images: &[NewImage<'_>],
    ) -> Result<Vec<ImageRef>, AttachmentError> {
        let count = Self::unsent_images(thread) + images.len();
        if count > MAX_IMAGES_PER_MESSAGE {
            return Err(AttachmentError::TooMany { count });
        }
        let checked = images
            .iter()
            .map(AttachmentHelpers::check)
            .collect::<Result<Vec<_>, _>>()?;
        let saved = checked
            .into_iter()
            .map(|image| self.save(&thread.id, image))
            .collect::<Result<Vec<_>, _>>()?;
        thread.push_user_blocks(saved.iter().cloned().map(ContentBlock::Image).collect());
        Ok(saved)
    }

    /// Fills `data` of every image that has none. A missing file leaves it empty; the
    /// adapter then sends a note instead.
    pub fn hydrate(&self, messages: &mut [Message]) {
        for block in messages.iter_mut().flat_map(|m| m.content.iter_mut()) {
            if let ContentBlock::Image(image) = block
                && image.data.is_none()
            {
                image.data = self
                    .read(image)
                    .map(|bytes| Arc::from(AttachmentHelpers::encode(&bytes)));
            }
        }
    }

    /// The file of the image with `sha256` in the thread, and its media type. Only files
    /// inside the attachment folder are returned.
    pub fn file(&self, thread: &AgentThread, sha256: &str) -> Option<(Vec<u8>, String)> {
        let image = thread
            .messages
            .iter()
            .flat_map(|m| m.content.iter())
            .find_map(|b| match b {
                ContentBlock::Image(image) if image.sha256 == sha256 => Some(image),
                _ => None,
            })?;
        Some((self.read(image)?, image.media_type.clone()))
    }

    /// The bytes of an attachment file; `None` when the path leaves the attachment folder
    /// or the file is gone.
    fn read(&self, image: &ImageRef) -> Option<Vec<u8>> {
        let rel = Path::new(&image.path);
        let inside = rel.starts_with(ATTACHMENTS_DIR)
            && rel.components().all(|c| matches!(c, Component::Normal(_)));
        if !inside {
            return None;
        }
        std::fs::read(self.root.join(rel)).ok()
    }

    /// Writes the file once (same bytes = same name) and returns its reference.
    fn save(&self, thread_id: &str, image: CheckedImage) -> Result<ImageRef, AttachmentError> {
        let CheckedImage {
            name,
            media_type,
            ext,
            bytes,
            width,
            height,
        } = image;
        let sha256 = AttachmentHelpers::sha256(&bytes);
        let rel = format!("{ATTACHMENTS_DIR}/{thread_id}/{sha256}.{ext}");
        let path = self.root.join(&rel);
        if !path.is_file() {
            Self::write(&path, &bytes).map_err(|source| AttachmentError::Io {
                path: rel.clone(),
                source,
            })?;
        }
        Ok(ImageRef {
            media_type: media_type.to_string(),
            path: rel,
            sha256,
            name: Some(name),
            width,
            height,
            bytes: bytes.len() as u64,
            data: Some(Arc::from(AttachmentHelpers::encode(&bytes))),
        })
    }

    fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, path)
    }

    /// Images already in the unsent user turn.
    fn unsent_images(thread: &AgentThread) -> usize {
        thread
            .messages
            .last()
            .filter(|m| m.role == Role::User)
            .map_or(0, |m| {
                m.content
                    .iter()
                    .filter(|b| matches!(b, ContentBlock::Image(_)))
                    .count()
            })
    }
}

/// An image that passed the checks.
struct CheckedImage {
    name: String,
    media_type: &'static str,
    ext: &'static str,
    bytes: Vec<u8>,
    width: Option<u32>,
    height: Option<u32>,
}

pub struct AttachmentHelpers;

impl AttachmentHelpers {
    /// Decodes base64, or a `data:<type>;base64,<data>` URL.
    pub fn decode(name: &str, data: &str) -> Result<Vec<u8>, AttachmentError> {
        let payload = data
            .strip_prefix("data:")
            .and_then(|rest| rest.split_once(','))
            .map_or(data, |(_, payload)| payload);
        base64::engine::general_purpose::STANDARD
            .decode(payload.trim())
            .map_err(|err| AttachmentError::Base64 {
                name: name.to_string(),
                reason: err.to_string(),
            })
    }

    /// True when `path` has an image extension (`png`, `jpg`, `jpeg`, `gif`, `webp`).
    pub fn is_image_path(path: &str) -> bool {
        Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
    }

    /// `12 KB`, `1.4 MB`.
    pub fn human_size(bytes: u64) -> String {
        match bytes {
            0..1024 => format!("{bytes} B"),
            1024..1_048_576 => format!("{} KB", bytes.div_ceil(1024)),
            _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
        }
    }

    fn encode(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn sha256(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .fold(String::with_capacity(64), |mut out, b| {
                out.push_str(&format!("{b:02x}"));
                out
            })
    }

    /// The type comes from the bytes; the size limit applies first.
    fn check(image: &NewImage<'_>) -> Result<CheckedImage, AttachmentError> {
        let NewImage { name, bytes } = image;
        let name = name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or("image")
            .to_string();
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(AttachmentError::TooLarge {
                name,
                bytes: bytes.len(),
            });
        }
        let (media_type, ext) = match imagesize::image_type(bytes) {
            Ok(imagesize::ImageType::Png) => ("image/png", "png"),
            Ok(imagesize::ImageType::Jpeg) => ("image/jpeg", "jpg"),
            Ok(imagesize::ImageType::Gif) => ("image/gif", "gif"),
            Ok(imagesize::ImageType::Webp) => ("image/webp", "webp"),
            Ok(other) => {
                return Err(AttachmentError::Unsupported {
                    name,
                    detail: format!("{other:?}"),
                });
            }
            Err(err) => {
                return Err(AttachmentError::Unsupported {
                    name,
                    detail: err.to_string(),
                });
            }
        };
        let size = imagesize::blob_size(bytes).ok();
        Ok(CheckedImage {
            name,
            media_type,
            ext,
            bytes: bytes.to_vec(),
            width: size.map(|s| s.width as u32),
            height: size.map(|s| s.height as u32),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A valid 2x3 PNG (header and IHDR are enough for the type and size checks).
    pub(crate) fn png() -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        bytes.extend([0, 0, 0, 13]);
        bytes.extend(b"IHDR");
        bytes.extend(2u32.to_be_bytes());
        bytes.extend(3u32.to_be_bytes());
        bytes.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
        bytes
    }

    pub(crate) fn repo() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-attach-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn saves_the_file_once_and_adds_a_reference() {
        let root = repo();
        let store = AttachmentStore::new(&root);
        let mut thread = AgentThread::new("t1".into(), ".".into(), String::new());
        let bytes = png();
        let saved = store
            .attach(
                &mut thread,
                &[
                    NewImage {
                        name: Some("shot.png"),
                        bytes: &bytes,
                    },
                    NewImage {
                        name: None,
                        bytes: &bytes,
                    },
                ],
            )
            .unwrap();
        let first = &saved[0];
        assert_eq!(first.media_type, "image/png");
        assert_eq!((first.width, first.height), (Some(2), Some(3)));
        assert_eq!(first.bytes, bytes.len() as u64);
        assert_eq!(
            first.path,
            format!(".connor-state/attachments/t1/{}.png", first.sha256)
        );
        assert_eq!(std::fs::read(root.join(&first.path)).unwrap(), bytes);
        assert_eq!(saved[1].name.as_deref(), Some("image"));
        assert_eq!(first.label(), "[image: shot.png, 2x3]");
        assert_eq!(thread.messages.len(), 1);
        assert_eq!(thread.messages[0].content.len(), 2);
        let (served, media_type) = store.file(&thread, &first.sha256).unwrap();
        assert_eq!((served, media_type.as_str()), (bytes, "image/png"));
        assert!(store.file(&thread, "nope").is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn checks_type_size_and_count() {
        let root = repo();
        let store = AttachmentStore::new(&root);
        let mut thread = AgentThread::new("t2".into(), ".".into(), String::new());
        let err = store
            .attach(
                &mut thread,
                &[NewImage {
                    name: Some("a.txt"),
                    bytes: b"hello there, not an image",
                }],
            )
            .unwrap_err();
        assert!(matches!(err, AttachmentError::Unsupported { .. }), "{err}");
        let mut big = png();
        big.resize(MAX_IMAGE_BYTES + 1, 0);
        let err = store
            .attach(
                &mut thread,
                &[NewImage {
                    name: Some("big.png"),
                    bytes: &big,
                }],
            )
            .unwrap_err();
        assert!(matches!(err, AttachmentError::TooLarge { .. }), "{err}");
        let bytes = png();
        let nine: Vec<NewImage<'_>> = (0..9)
            .map(|_| NewImage {
                name: None,
                bytes: &bytes,
            })
            .collect();
        let err = store.attach(&mut thread, &nine).unwrap_err();
        assert_eq!(err.to_string(), "9 images in one message; the limit is 8");
        assert!(thread.messages.is_empty());
        store.attach(&mut thread, &nine[..8]).unwrap();
        let err = store.attach(&mut thread, &nine[..1]).unwrap_err();
        assert!(matches!(err, AttachmentError::TooMany { count: 9 }));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hydrate_loads_bytes_and_skips_paths_outside_the_folder() {
        let root = repo();
        let store = AttachmentStore::new(&root);
        let mut thread = AgentThread::new("t3".into(), ".".into(), String::new());
        let bytes = png();
        store
            .attach(
                &mut thread,
                &[NewImage {
                    name: None,
                    bytes: &bytes,
                }],
            )
            .unwrap();
        let mut outside = thread.messages[0].clone();
        if let ContentBlock::Image(image) = &mut outside.content[0] {
            image.data = None;
            image.path = "../secret.png".to_string();
        }
        let mut messages = thread.messages.clone();
        if let ContentBlock::Image(image) = &mut messages[0].content[0] {
            image.data = None;
        }
        messages.push(outside);
        store.hydrate(&mut messages);
        let data = |m: &Message| match &m.content[0] {
            ContentBlock::Image(image) => image.data.clone(),
            _ => None,
        };
        assert_eq!(
            data(&messages[0]).as_deref(),
            Some(AttachmentHelpers::encode(&bytes).as_str())
        );
        assert_eq!(data(&messages[1]), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn decodes_base64_and_data_urls() {
        assert_eq!(AttachmentHelpers::decode("x", "aGk=").unwrap(), b"hi");
        assert_eq!(
            AttachmentHelpers::decode("x", "data:image/png;base64,aGk=").unwrap(),
            b"hi"
        );
        assert!(AttachmentHelpers::decode("x", "%%%").is_err());
        assert!(AttachmentHelpers::is_image_path("docs/Shot.PNG"));
        assert!(!AttachmentHelpers::is_image_path("src/main.rs"));
        assert_eq!(AttachmentHelpers::human_size(1500), "2 KB");
        assert_eq!(AttachmentHelpers::human_size(3 * 1_048_576), "3.0 MB");
    }
}
