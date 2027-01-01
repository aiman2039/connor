//! Images attached to a user message.
//!
//! Each image is saved once as `attachments/<thread>/<sha256>.<ext>` in the repo's session
//! data folder ([`UserState`]). The thread log keeps only an [`ImageRef`] (media type,
//! path, SHA-256, name, size); the bytes are loaded into the request before a model call.
//! Limits: PNG, JPEG, GIF or WebP (checked from the bytes, not the name), at most 5 MB
//! each and 8 per message.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use sha2::{Digest, Sha256};

use crate::agent::thread::AgentThread;
use crate::agent::worktree::WorktreeHelpers;
use crate::llm::{ContentBlock, ImageRef, Message, Role};
use crate::scope::{AtomicFile, UserState};

/// Folder of the attachment files, in the session data folder.
pub const ATTACHMENTS_DIR: &str = "attachments";
/// Start of the paths in the logs of older versions, which were repo-relative.
const OLD_PREFIX: &str = ".connor-state";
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
    /// The session data folder of the repo.
    data: PathBuf,
}

impl AttachmentStore {
    /// `root` may be the repo root or a thread worktree root.
    pub fn new(root: &Path) -> Self {
        Self {
            data: UserState::dir(&WorktreeHelpers::main_root(root)),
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
        let blocks = messages.iter_mut().flat_map(|m| m.content.iter_mut());
        self.fill(blocks.filter_map(|block| match block {
            ContentBlock::Image(image) => Some(image),
            _ => None,
        }));
    }

    /// [`Self::hydrate`] for images alone.
    pub fn fill<'i>(&self, images: impl IntoIterator<Item = &'i mut ImageRef>) {
        for image in images.into_iter().filter(|image| image.data.is_none()) {
            image.data = self
                .read(image)
                .map(|bytes| Arc::from(AttachmentHelpers::encode(&bytes)));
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
        let rel = rel.strip_prefix(OLD_PREFIX).unwrap_or(rel);
        let inside = rel.starts_with(ATTACHMENTS_DIR)
            && rel.components().all(|c| matches!(c, Component::Normal(_)));
        if !inside {
            return None;
        }
        std::fs::read(self.data.join(rel)).ok()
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
        let path = self.data.join(&rel);
        if !path.is_file() {
            AtomicFile::write(&path, &bytes).map_err(|source| AttachmentError::Io {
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

    /// Deletes the images saved for the thread `id`; none is fine. A fork shows the images of
    /// its source: the caller makes sure that no log names them ([`Self::folder`]).
    pub fn remove(&self, id: &str) -> std::io::Result<()> {
        match std::fs::remove_dir_all(self.data.join(Self::folder(id))) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        }
    }

    /// The start of the path of each image saved for the thread `id`, as logs have it.
    pub fn folder(id: &str) -> String {
        format!("{ATTACHMENTS_DIR}/{id}/")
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
            1_048_576..1_073_741_824 => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
            _ => format!("{:.1} GB", bytes as f64 / 1_073_741_824.0),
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
        let info = Self::image_info(bytes).ok_or_else(|| AttachmentError::Unsupported {
            name: name.clone(),
            detail: "the bytes are not PNG, JPEG, GIF or WebP".to_string(),
        })?;
        Ok(CheckedImage {
            name,
            media_type: info.media_type,
            ext: info.ext,
            bytes: bytes.to_vec(),
            width: info.width,
            height: info.height,
        })
    }

    /// The image kind and pixel size from the bytes (headers only).
    fn image_info(bytes: &[u8]) -> Option<ImageInfo> {
        if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
            if bytes.get(8..16) != Some(&b"\x00\x00\x00\x0dIHDR"[..]) {
                return None;
            }
            let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
            let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
            return Some(ImageInfo::new(
                "image/png",
                "png",
                Some(width),
                Some(height),
            ));
        }
        if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            let width = u32::from(u16::from_le_bytes(bytes.get(6..8)?.try_into().ok()?));
            let height = u32::from(u16::from_le_bytes(bytes.get(8..10)?.try_into().ok()?));
            return Some(ImageInfo::new(
                "image/gif",
                "gif",
                Some(width),
                Some(height),
            ));
        }
        if bytes.starts_with(&[0xFF, 0xD8]) {
            let (width, height) = Self::jpeg_size(bytes);
            return Some(ImageInfo::new("image/jpeg", "jpg", width, height));
        }
        if bytes.get(0..4) == Some(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            let (width, height) = Self::webp_size(bytes);
            return Some(ImageInfo::new("image/webp", "webp", width, height));
        }
        None
    }

    fn jpeg_size(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
        let mut at = 2;
        while at + 4 <= bytes.len() {
            if bytes[at] != 0xFF {
                at += 1;
                continue;
            }
            while at + 1 < bytes.len() && bytes[at + 1] == 0xFF {
                at += 1;
            }
            if at + 4 > bytes.len() {
                break;
            }
            let marker = bytes[at + 1];
            if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
                at += 2;
                continue;
            }
            let len = usize::from(u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]));
            if len < 2 || at + 2 + len > bytes.len() {
                break;
            }
            let is_sof = (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
            if is_sof && len >= 7 && at + 9 <= bytes.len() {
                let height = u32::from(u16::from_be_bytes([bytes[at + 5], bytes[at + 6]]));
                let width = u32::from(u16::from_be_bytes([bytes[at + 7], bytes[at + 8]]));
                return (Some(width), Some(height));
            }
            at += 2 + len;
        }
        (None, None)
    }

    fn webp_size(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
        match bytes.get(12..16) {
            Some(b"VP8 ") => {
                let word = |range: std::ops::Range<usize>| {
                    bytes
                        .get(range)
                        .and_then(|b| <[u8; 2]>::try_from(b).ok())
                        .map(u16::from_le_bytes)
                };
                match (word(26..28), word(28..30)) {
                    (Some(width), Some(height)) => (
                        Some(u32::from(width & 0x3FFF)),
                        Some(u32::from(height & 0x3FFF)),
                    ),
                    _ => (None, None),
                }
            }
            Some(b"VP8L") => {
                let Some(bits) = bytes
                    .get(21..25)
                    .and_then(|b| <[u8; 4]>::try_from(b).ok())
                    .map(u32::from_le_bytes)
                else {
                    return (None, None);
                };
                (Some((bits & 0x3FFF) + 1), Some(((bits >> 14) & 0x3FFF) + 1))
            }
            Some(b"VP8X") => {
                let width = bytes
                    .get(24..27)
                    .and_then(|b| <[u8; 3]>::try_from(b).ok())
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], 0]) + 1);
                let height = bytes
                    .get(27..30)
                    .and_then(|b| <[u8; 3]>::try_from(b).ok())
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], 0]) + 1);
                (width, height)
            }
            _ => (None, None),
        }
    }
}

struct ImageInfo {
    media_type: &'static str,
    ext: &'static str,
    width: Option<u32>,
    height: Option<u32>,
}

impl ImageInfo {
    fn new(
        media_type: &'static str,
        ext: &'static str,
        width: Option<u32>,
        height: Option<u32>,
    ) -> Self {
        Self {
            media_type,
            ext,
            width,
            height,
        }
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

    pub(crate) fn repo() -> crate::scope::TestRepo {
        crate::scope::TestRepo::new("attach")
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
        assert_eq!(first.path, format!("attachments/t1/{}.png", first.sha256));
        assert_eq!(
            std::fs::read(UserState::dir(&root).join(&first.path)).unwrap(),
            bytes
        );
        assert_eq!(saved[1].name.as_deref(), Some("image"));
        assert_eq!(first.label(), "[image: shot.png, 2x3]");
        assert_eq!(thread.messages.len(), 1);
        assert_eq!(thread.messages[0].content.len(), 2);
        let (served, media_type) = store.file(&thread, &first.sha256).unwrap();
        assert_eq!((served, media_type.as_str()), (bytes, "image/png"));
        assert!(store.file(&thread, "nope").is_none());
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
        // Logs of older versions name the file from the repo root.
        if let ContentBlock::Image(image) = &mut messages[0].content[0] {
            image.data = None;
            image.path = format!(".connor-state/{}", image.path);
        }
        store.hydrate(&mut messages[..1]);
        assert!(data(&messages[0]).is_some());
    }

    #[test]
    fn reads_image_type_and_size_from_png_gif_jpeg_and_webp_headers() {
        let info = |bytes: &[u8]| {
            let out = AttachmentHelpers::check(&NewImage {
                name: Some("img"),
                bytes,
            })
            .unwrap();
            (out.media_type, out.ext, out.width, out.height)
        };
        assert_eq!(info(&png()), ("image/png", "png", Some(2), Some(3)));
        let gif = b"GIF89a\x20\x00\x10\x00";
        assert_eq!(info(gif), ("image/gif", "gif", Some(32), Some(16)));
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xFF, 0xC0, 0x00, 0x11, 0x08];
        jpeg.extend(16u16.to_be_bytes());
        jpeg.extend(32u16.to_be_bytes());
        jpeg.resize(24, 0);
        assert_eq!(info(&jpeg), ("image/jpeg", "jpg", Some(32), Some(16)));
        let mut webp = b"RIFF".to_vec();
        webp.extend(20u32.to_le_bytes());
        webp.extend(b"WEBP");
        webp.extend(b"VP8X");
        webp.extend(10u32.to_le_bytes());
        webp.extend([0; 4]);
        webp.extend([31, 0, 0]);
        webp.extend([15, 0, 0]);
        assert_eq!(info(&webp), ("image/webp", "webp", Some(32), Some(16)));
        let missing_ihdr = [
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0,
        ];
        assert!(
            AttachmentHelpers::check(&NewImage {
                name: Some("bad.png"),
                bytes: &missing_ihdr,
            })
            .is_err()
        );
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
        assert_eq!(AttachmentHelpers::human_size(3 << 30), "3.0 GB");
    }
}
