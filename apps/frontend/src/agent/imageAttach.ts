// Images pasted or dropped on the agent composer. Pure helpers; AgentPanel holds the
// state and reads the files. The server checks the same limits again (from the bytes).

/** Image types the models accept. */
export const IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp'] as const;
/** Largest image, in bytes (5 MB). */
export const MAX_IMAGE_BYTES = 5 * 1024 * 1024;
/** Most images in one message. */
export const MAX_IMAGES = 8;

/** A file as the browser gives it (File, or a test stand-in). */
export interface ImageFileInfo {
  name: string;
  type: string;
  size: number;
}

/** An image waiting in the composer, shown as a thumbnail with ×. */
export interface PendingImage {
  id: string;
  name: string;
  mediaType: string;
  size: number;
  /** `data:<type>;base64,…`: the thumbnail source and the payload. */
  dataUrl: string;
}

/** The `images` item of `POST …/messages`. */
export interface ImageBody {
  media_type: string;
  data: string;
  name: string;
}

/** Why `file` cannot be attached; null when it can. */
export function imageError(file: ImageFileInfo): string | null {
  if (!(IMAGE_TYPES as readonly string[]).includes(file.type)) {
    return `${file.name || 'file'}: not a PNG, JPEG, GIF or WebP image`;
  }
  if (file.size > MAX_IMAGE_BYTES) return `${file.name || 'image'}: ${formatSize(file.size)}; the limit is 5 MB`;
  return null;
}

/** The files that are images, kept in order (a paste or drop may also carry text). */
export function imageFiles<T extends ImageFileInfo>(files: readonly T[]): T[] {
  return files.filter((f) => f.type.startsWith('image/'));
}

/**
 * Adds checked images to the composer list. Bad files and files over the per-message
 * limit are left out with a reason.
 */
export function addImages(current: readonly PendingImage[], added: readonly PendingImage[]): { images: PendingImage[]; errors: string[] } {
  const images = [...current];
  const errors: string[] = [];
  for (const image of added) {
    const error = imageError({ name: image.name, type: image.mediaType, size: image.size });
    if (error) {
      errors.push(error);
    } else if (images.length >= MAX_IMAGES) {
      errors.push(`${image.name}: at most ${MAX_IMAGES} images per message`);
    } else {
      images.push(image);
    }
  }
  return { images, errors };
}

export function removeImage(images: readonly PendingImage[], id: string): PendingImage[] {
  return images.filter((image) => image.id !== id);
}

/** The request body items: base64 without the `data:` prefix. */
export function imageBodies(images: readonly PendingImage[]): ImageBody[] {
  return images.map((image) => ({
    media_type: image.mediaType,
    data: image.dataUrl.slice(image.dataUrl.indexOf(',') + 1),
    name: image.name,
  }));
}

/** A paste has no file name; give it one from its type (`image.png`). */
export function imageName(name: string, mediaType: string): string {
  if (name.trim()) return name;
  const ext = mediaType === 'image/jpeg' ? 'jpg' : mediaType.split('/')[1] || 'png';
  return `image.${ext}`;
}

/** `512 B`, `12 KB`, `1.4 MB`. */
export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.ceil(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** Where the server serves an image attached in a thread. */
export function attachmentUrl(thread: string, sha256: string): string {
  return `/api/agent/threads/${encodeURIComponent(thread)}/attachments/${encodeURIComponent(sha256)}`;
}

/** The caption of an attached image in the transcript: `shot.png · 640×480 · 12 KB`. */
export function imageCaption(entry: { name?: string | null; width?: number | null; height?: number | null; bytes: number }): string {
  const parts = [entry.name || 'image'];
  if (entry.width && entry.height) parts.push(`${entry.width}×${entry.height}`);
  parts.push(formatSize(entry.bytes));
  return parts.join(' · ');
}
