import { describe, expect, it } from 'vitest';

import { addImages, attachmentUrl, formatSize, imageBodies, imageCaption, imageError, imageFiles, imageName, MAX_IMAGE_BYTES, MAX_IMAGES, removeImage, type PendingImage } from './imageAttach.js';

const image = (id: string, over: Partial<PendingImage> = {}): PendingImage => ({
  id,
  name: `${id}.png`,
  mediaType: 'image/png',
  size: 10,
  dataUrl: 'data:image/png;base64,aGk=',
  ...over,
});

describe('imageAttach', () => {
  it('checks type and size', () => {
    expect(imageError({ name: 'a.png', type: 'image/png', size: 1 })).toBeNull();
    expect(imageError({ name: 'a.webp', type: 'image/webp', size: MAX_IMAGE_BYTES })).toBeNull();
    expect(imageError({ name: 'a.bmp', type: 'image/bmp', size: 1 })).toBe('a.bmp: not a PNG, JPEG, GIF or WebP image');
    expect(imageError({ name: 'big.jpg', type: 'image/jpeg', size: MAX_IMAGE_BYTES + 1 })).toBe('big.jpg: 5.0 MB; the limit is 5 MB');
    expect(imageFiles([{ name: 'a', type: 'text/plain', size: 1 }, { name: 'b', type: 'image/gif', size: 1 }]).map((f) => f.name)).toEqual(['b']);
  });

  it('adds up to the limit and removes by id', () => {
    const seven = Array.from({ length: 7 }, (_, i) => image(`i${i}`));
    const { images, errors } = addImages(seven, [image('ok'), image('bad', { mediaType: 'image/tiff', name: 'x.tiff' }), image('extra')]);
    expect(images.map((i) => i.id)).toEqual([...seven.map((i) => i.id), 'ok']);
    expect(images).toHaveLength(MAX_IMAGES);
    expect(errors).toEqual(['x.tiff: not a PNG, JPEG, GIF or WebP image', `extra.png: at most ${MAX_IMAGES} images per message`]);
    expect(removeImage(images, 'ok').map((i) => i.id)).not.toContain('ok');
  });

  it('builds the request body and names', () => {
    expect(imageBodies([image('a')])).toEqual([{ media_type: 'image/png', data: 'aGk=', name: 'a.png' }]);
    expect(imageName('', 'image/jpeg')).toBe('image.jpg');
    expect(imageName('', 'image/webp')).toBe('image.webp');
    expect(imageName('shot.png', 'image/png')).toBe('shot.png');
  });

  it('formats sizes, captions and URLs', () => {
    expect(formatSize(512)).toBe('512 B');
    expect(formatSize(1500)).toBe('2 KB');
    expect(formatSize(3 * 1024 * 1024)).toBe('3.0 MB');
    expect(imageCaption({ name: 'a.png', width: 2, height: 3, bytes: 70 })).toBe('a.png · 2×3 · 70 B');
    expect(imageCaption({ name: null, bytes: 2048 })).toBe('image · 2 KB');
    expect(attachmentUrl('t1', 'ab')).toBe('/api/agent/threads/t1/attachments/ab');
  });
});
